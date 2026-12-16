#![cfg(not(target_os = "windows"))]
#![allow(clippy::unwrap_used)]

use core_test_support::responses;
use core_test_support::test_codex_exec::test_codex_exec;
use serde_json::Value;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_includes_output_schema_in_request() -> anyhow::Result<()> {
    let test = test_codex_exec();

    let schema_contents = serde_json::json!({
        "type": "object",
        "properties": {
            "answer": { "type": "string" }
        },
        "required": ["answer"],
        "additionalProperties": false
    });
    let schema_path = test.cwd_path().join("schema.json");
    std::fs::write(&schema_path, serde_json::to_vec_pretty(&schema_contents)?)?;
    let expected_schema: Value = schema_contents;

    let server = responses::start_mock_server().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp1"),
        responses::ev_assistant_message("m1", "fixture hello"),
        responses::ev_completed("resp1"),
    ]);
    let response_mock = responses::mount_sse_once(&server, body).await;

    test.cmd_with_server(&server)
        .arg("--skip-git-repo-check")
        // keep using -C in the test to exercise the flag as well
        .arg("-C")
        .arg(test.cwd_path())
        .arg("--output-schema")
        .arg(&schema_path)
        .arg("-m")
        .arg("gpt-5.1")
        .arg("tell me a joke")
        .assert()
        .success();

    let request = response_mock.single_request();
    let payload: Value = request.body_json();
    let text = payload.get("text").expect("request missing text field");
    let format = text
        .get("format")
        .expect("request missing text.format field");
    assert_eq!(
        format,
        &serde_json::json!({
            "name": "codex_output_schema",
            "type": "json_schema",
            "strict": true,
            "schema": expected_schema,
        })
    );

    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_json_untrusted_dir_emits_json_error_on_stdout() -> anyhow::Result<()> {
    let test = test_codex_exec();
    let assert = test
        .cmd()
        .arg("--json")
        .arg("-C")
        .arg(test.cwd_path())
        .arg("hello")
        .assert()
        .failure();

    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    let first_line = stdout
        .lines()
        .next()
        .expect("expected JSON error event on stdout");
    let event: Value = serde_json::from_str(first_line)?;
    assert_eq!(event["type"], "error");
    assert!(
        event["message"]
            .as_str()
            .unwrap_or("")
            .contains("Not inside a trusted directory"),
        "unexpected error message: {event}"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn exec_no_tools_omits_tools_and_emits_served_model_on_turn_completed() -> anyhow::Result<()>
{
    let test = test_codex_exec();
    let server = responses::start_mock_server().await;
    let body = responses::sse(vec![
        responses::ev_response_created("resp1"),
        responses::ev_assistant_message("m1", "{\"verdict\":\"approve\"}"),
        responses::ev_completed("resp1"),
    ]);
    let response_mock = responses::mount_response_once(
        &server,
        responses::sse_response(body).insert_header("x-hanzo-served", "zen7-coder-35b-a3b"),
    )
    .await;

    let assert = test
        .cmd_with_server(&server)
        .arg("--skip-git-repo-check")
        .arg("--json")
        .arg("--no-tools")
        .arg("-C")
        .arg(test.cwd_path())
        .arg("-m")
        .arg("gpt-5.1")
        .arg("review diff")
        .assert()
        .success();

    let request = response_mock.single_request();
    let payload: Value = request.body_json();
    let tools = payload
        .get("tools")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    assert!(tools.is_empty(), "expected no tools when --no-tools is set, got {tools:?}");

    let stdout = String::from_utf8_lossy(&assert.get_output().stdout);
    let turn_completed = stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .find(|ev| ev.get("type").and_then(Value::as_str) == Some("turn.completed"))
        .expect("expected turn.completed JSONL event");
    assert_eq!(turn_completed["type"], "turn.completed");
    assert_eq!(turn_completed["model"], "zen7-coder-35b-a3b");
    Ok(())
}
