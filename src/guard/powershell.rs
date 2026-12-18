//! Windows PowerShell `-EncodedCommand` UTF-16LE encoding and `#< CLIXML` decoding helpers.
//!
//! Encodes PowerShell `-Command` scripts into quote/newline-safe UTF-16LE Base64
//! `-NoProfile -NonInteractive -InputFormat Text -OutputFormat Text -EncodedCommand ...`
//! invocations with BOM-less UTF-8 stdout/stderr and exit-code propagation, and decodes
//! PowerShell 5.1 `#< CLIXML` stderr envelopes into plain UTF-8 text.

use std::borrow::Cow;
use std::path::Path;
use std::sync::OnceLock;

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use regex::Regex;

const POWERSHELL_SWITCH_FLAGS: &[&str] =
    &["-nologo", "-noprofile", "-noninteractive", "-sta", "-mta"];
const POWERSHELL_VALUE_FLAGS: &[&str] = &[
    "-inputformat",
    "-if",
    "-outputformat",
    "-of",
    "-executionpolicy",
    "-ep",
];

/// Prefixed command for PowerShell calls to request UTF-8 console output.
pub const UTF8_OUTPUT_PREFIX: &str =
    "try { [Console]::OutputEncoding=[System.Text.Encoding]::UTF8 } catch {}\n";

/// Prologue prepended inside `-EncodedCommand` scripts for clean BOM-less UTF-8 output.
pub const ENCODED_EXEC_PROLOGUE: &str = concat!(
    "$ProgressPreference = 'SilentlyContinue'\n",
    "if ($PSStyle) { $PSStyle.OutputRendering = 'PlainText' }\n",
    "try { $OutputEncoding = [Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false) } catch {}\n",
);

/// Epilogue appended inside non-interactive `-EncodedCommand` scripts so exit codes propagate.
pub const ENCODED_EXEC_EPILOGUE: &str = concat!(
    "\n\n",
    "$__ok = $?; $__code = $LASTEXITCODE\n",
    "if (-not $__ok) { if ($__code) { exit $__code } else { exit 1 } }\n",
    "exit 0\n",
);

/// Returns true if `program` refers to `pwsh` or `powershell` (handling Windows backslashes and `.exe`).
pub fn is_powershell_executable(program: &str) -> bool {
    let trimmed = program.trim();
    let tail = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let stem = Path::new(tail)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(tail)
        .to_ascii_lowercase();
    matches!(stem.as_str(), "pwsh" | "powershell")
}

/// Encodes a PowerShell script string as UTF-16LE Base64 for `-EncodedCommand`.
pub fn encode_powershell_utf16le_base64(script: &str) -> String {
    let mut utf16le = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16le.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64_STANDARD.encode(utf16le)
}

/// Decodes a UTF-16LE Base64 `-EncodedCommand` payload back into UTF-8.
pub fn decode_powershell_utf16le_base64(encoded: &str) -> Option<String> {
    let bytes = BASE64_STANDARD.decode(encoded.trim()).ok()?;
    let (pairs, remainder) = bytes.as_chunks::<2>();
    if !remainder.is_empty() {
        return None;
    }
    let units: Vec<u16> = pairs.iter().copied().map(u16::from_le_bytes).collect();
    String::from_utf16(&units).ok()
}

fn strip_encoded_wrapper(script: &str) -> &str {
    let without_prologue = script
        .strip_prefix(ENCODED_EXEC_PROLOGUE)
        .or_else(|| script.strip_prefix(UTF8_OUTPUT_PREFIX))
        .unwrap_or(script);
    without_prologue
        .strip_suffix(ENCODED_EXEC_EPILOGUE)
        .unwrap_or(without_prologue)
}

/// Wraps a raw PowerShell script with BOM-less UTF-8 setup and optional exit-code propagation.
pub fn wrap_powershell_script_for_encoded_exec(script: &str, preserve_exit_code: bool) -> String {
    let body = strip_encoded_wrapper(script);
    if preserve_exit_code {
        format!("{ENCODED_EXEC_PROLOGUE}{body}{ENCODED_EXEC_EPILOGUE}")
    } else {
        format!("{ENCODED_EXEC_PROLOGUE}{body}")
    }
}

/// Rewrites a PowerShell `-Command <raw_script>` argv into a quote/newline-safe
/// `-EncodedCommand <UTF-16LE-Base64>` invocation.
pub fn encode_powershell_command_for_exec(command: &[String]) -> Vec<String> {
    encode_powershell_command_for_exec_with_options(command, true)
}

/// Variant of [`encode_powershell_command_for_exec`] that omits `-NonInteractive` and
/// `-InputFormat Text` for interactive PTY sessions.
pub fn encode_powershell_command_for_exec_with_options(
    command: &[String],
    non_interactive: bool,
) -> Vec<String> {
    if has_encoded_command_flag(command) {
        return command.to_vec();
    }
    let Some((shell, script)) = extract_powershell_command(command) else {
        return command.to_vec();
    };

    let has_nologo = command[1..]
        .iter()
        .take_while(|arg| !arg.eq_ignore_ascii_case("-Command") && !arg.eq_ignore_ascii_case("-c"))
        .any(|arg| arg.eq_ignore_ascii_case("-NoLogo"));

    let wrapped = wrap_powershell_script_for_encoded_exec(script, non_interactive);
    let encoded = encode_powershell_utf16le_base64(&wrapped);

    let mut args = Vec::with_capacity(9);
    args.push(shell.to_string());
    if has_nologo {
        args.push("-NoLogo".to_string());
    }
    args.push("-NoProfile".to_string());
    if non_interactive {
        args.push("-NonInteractive".to_string());
        args.push("-InputFormat".to_string());
        args.push("Text".to_string());
        args.push("-OutputFormat".to_string());
        args.push("Text".to_string());
    }
    args.push("-EncodedCommand".to_string());
    args.push(encoded);
    args
}

fn has_encoded_command_flag(command: &[String]) -> bool {
    if command.len() < 3 || !is_powershell_executable(&command[0]) {
        return false;
    }
    let mut i = 1usize;
    while i + 1 < command.len() {
        let lower = command[i].to_ascii_lowercase();
        if matches!(lower.as_str(), "-encodedcommand" | "-ec") {
            return i + 2 == command.len();
        }
        if POWERSHELL_VALUE_FLAGS.contains(&lower.as_str()) {
            i += 2;
            continue;
        }
        if POWERSHELL_SWITCH_FLAGS.contains(&lower.as_str()) {
            i += 1;
            continue;
        }
        return false;
    }
    false
}

/// Extracts `(shell, script)` from a PowerShell `-Command`/`-c` argv.
pub fn extract_powershell_command(command: &[String]) -> Option<(&str, &str)> {
    if command.len() < 3 || !is_powershell_executable(&command[0]) {
        return None;
    }
    let shell = &command[0];
    let mut i = 1usize;
    while i + 1 < command.len() {
        let lower = command[i].to_ascii_lowercase();
        if lower == "-command" || lower == "-c" {
            return (i + 2 == command.len()).then_some((shell.as_str(), command[i + 1].as_str()));
        }
        if POWERSHELL_VALUE_FLAGS.contains(&lower.as_str()) {
            if i + 2 >= command.len() {
                return None;
            }
            i += 2;
            continue;
        }
        if !POWERSHELL_SWITCH_FLAGS.contains(&lower.as_str()) {
            return None;
        }
        i += 1;
    }
    None
}

/// Extracts the raw PowerShell script from either `-Command` or `-EncodedCommand`,
/// stripping the internal UTF-8/exit-code wrapper if present.
pub fn extract_powershell_script(command: &[String]) -> Option<(&str, Cow<'_, str>)> {
    if let Some((shell, script)) = extract_powershell_command(command) {
        return Some((shell, Cow::Borrowed(strip_encoded_wrapper(script))));
    }
    if has_encoded_command_flag(command) {
        let decoded = decode_powershell_utf16le_base64(command.last()?)?;
        let stripped = strip_encoded_wrapper(&decoded).to_string();
        return Some((command[0].as_str(), Cow::Owned(stripped)));
    }
    None
}

fn clixml_block_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r#"(?s)#< CLIXML\r?\n<Objs Version="[^"]*" xmlns="http://schemas\.microsoft\.com/powershell/2004/04">(.*?)</Objs>"#,
        )
        .expect("valid CLIXML block regex")
    })
}

fn clixml_string_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#"(?s)<S S="([^"]*)">(.*?)</S>"#).expect("valid CLIXML string regex")
    })
}

/// Decodes Windows PowerShell 5.1 `#< CLIXML` serialized stderr blocks into plain UTF-8 text.
pub fn decode_powershell_clixml(output: &str) -> String {
    if !output.contains("#< CLIXML") {
        return output.to_string();
    }
    clixml_block_re()
        .replace_all(output, |caps: &regex::Captures<'_>| {
            let mut decoded = String::new();
            for item in clixml_string_re().captures_iter(&caps[1]) {
                let stream = &item[1];
                if stream.eq_ignore_ascii_case("progress") {
                    continue;
                }
                let unescaped_xml = unescape_xml_entities(&item[2]);
                decoded.push_str(&unescape_clixml_hex(&unescaped_xml));
            }
            decoded.replace("\r\n", "\n")
        })
        .into_owned()
}

fn unescape_xml_entities(input: &str) -> String {
    input
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn unescape_clixml_hex(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut utf16_run: Vec<u16> = Vec::new();
    let flush_utf16 = |buf: &mut Vec<u16>, dest: &mut String| {
        if !buf.is_empty() {
            dest.push_str(&String::from_utf16_lossy(buf));
            buf.clear();
        }
    };
    let mut i = 0usize;
    while i < bytes.len() {
        if i + 7 <= bytes.len()
            && bytes[i] == b'_'
            && (bytes[i + 1] == b'x' || bytes[i + 1] == b'X')
            && bytes[i + 6] == b'_'
        {
            if let Ok(hex_str) = std::str::from_utf8(&bytes[i + 2..i + 6]) {
                if let Ok(unit) = u16::from_str_radix(hex_str, 16) {
                    utf16_run.push(unit);
                    i += 7;
                    continue;
                }
            }
        }
        flush_utf16(&mut utf16_run, &mut out);
        let ch = input[i..].chars().next().expect("valid char boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    flush_utf16(&mut utf16_run, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_and_roundtrips_multiline_powershell_command() {
        let cmd = vec![
            r"C:\Program Files\PowerShell\7\pwsh.exe".to_string(),
            "-NoLogo".to_string(),
            "-Command".to_string(),
            "Write-Output \"hello\nworld\"".to_string(),
        ];
        let encoded = encode_powershell_command_for_exec(&cmd);
        assert!(encoded.iter().any(|a| a == "-EncodedCommand"));
        assert!(encoded.iter().any(|a| a == "-NonInteractive"));
        assert_eq!(encode_powershell_command_for_exec(&encoded), encoded);

        let (shell, script) = extract_powershell_script(&encoded).expect("decode script");
        assert_eq!(shell, cmd[0]);
        assert_eq!(script, "Write-Output \"hello\nworld\"");
    }

    #[test]
    fn leaves_non_powershell_commands_untouched() {
        let bash = vec!["bash".into(), "-lc".into(), "echo hi".into()];
        assert_eq!(encode_powershell_command_for_exec(&bash), bash);
    }

    #[test]
    fn decodes_powershell_clixml_and_drops_progress_noise() {
        let raw = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\" xmlns=\"http://schemas.microsoft.com/powershell/2004/04\"><S S=\"progress\">Preparing</S><S S=\"Error\">boom &lt;1&gt;_x000D__x000A_</S></Objs>";
        assert_eq!(decode_powershell_clixml(raw), "boom <1>\n");
        assert_eq!(decode_powershell_clixml("plain text"), "plain text");
    }
}
