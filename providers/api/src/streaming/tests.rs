use super::*;

fn collect(chunks: &[&str]) -> (Result<Value, ApiErrorKind>, Vec<String>) {
    let mut c = StreamCollector::new(Some(10), &Wire::Chat);
    let mut seen = Vec::new();
    let mut event = |e: ApiEvent| match e {
        ApiEvent::Text { kind, text, .. } => seen.push(format!("{kind}:{text}")),
        ApiEvent::OutputTokens(n) => seen.push(format!("out:{n:?}")),
        _ => {}
    };
    for chunk in chunks {
        if c.push(chunk.as_bytes(), &mut event).is_err() {
            return (Err(ApiErrorKind::MalformedResponse), seen);
        }
    }
    (c.finish(None, &mut event).map(|(reply, _)| reply), seen)
}

#[test]
fn assembles_content_tools_and_usage_across_split_frames() {
    let (v, seen) = collect(&[
        "data: {\"choices\":[{\"delta\":{\"content\":\"he\"}}]}\n\nda",
        "ta: {\"choices\":[{\"delta\":{\"content\":\"llo\",\"tool_calls\":[{\"index\":0,\"id\":\"c1\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"a\\\"\"}}]}}],\"usage\":{\"completion_tokens\":3}}\n\n",
        "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\":1}\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n",
    ]);
    let v = v.unwrap();
    let message = &v["choices"][0]["message"];
    assert_eq!(message["content"], "hello");
    assert_eq!(message["tool_calls"][0]["function"]["arguments"], "{\"a\":1}");
    assert_eq!(v["choices"][0]["finish_reason"], "tool_calls");
    assert!(seen.contains(&"out:Some(13)".to_string()) && seen.contains(&"content:llo".to_string()));
}

#[test]
fn responses_events_become_a_chat_reply() {
    let wire = Wire::Codex { instructions: String::new(), headers: Vec::new() };
    let mut c = StreamCollector::new(Some(0), &wire);
    let lines = [
        r#"{"type":"response.output_text.delta","delta":"{\"ok\""}"#,
        r#"{"type":"response.output_text.delta","delta":":true}"}"#,
        r#"{"type":"response.output_item.done","item":{"type":"function_call","call_id":"c1","name":"read_context","arguments":"{}"}}"#,
        r#"{"type":"response.completed","response":{"usage":{"input_tokens":9,"output_tokens":4,"total_tokens":13,"input_tokens_details":{"cached_tokens":5}}}}"#,
    ];
    for line in lines {
        c.push(format!("event: x\ndata: {line}\n\n").as_bytes(), &mut |_| {}).unwrap();
    }
    let (v, _) = c.finish(None, &mut |_| {}).unwrap();
    let choice = &v["choices"][0];
    assert_eq!(
        (choice["message"]["content"].as_str(), choice["finish_reason"].as_str()),
        (Some("{\"ok\":true}"), Some("tool_calls"))
    );
    assert_eq!(choice["message"]["tool_calls"][0]["function"]["name"], "read_context");
    assert_eq!(v["usage"]["prompt_tokens_details"]["cached_tokens"], 5);
    let mut failed = StreamCollector::new(None, &wire);
    assert!(failed.push(b"data: {\"type\":\"response.failed\"}\n\n", &mut |_| {}).is_err());
}

#[test]
fn encrypted_reasoning_reports_progress_without_public_text_or_a_result() {
    let mut stream = StreamCollector::new(None, &Wire::Responses);
    let mut phases = Vec::new();
    let mut event = |e| match e {
        ApiEvent::Phase(phase) => phases.push(phase),
        ApiEvent::Text { .. } => panic!("encrypted reasoning has no public text"),
        _ => {}
    };
    for frame in [
        json!({"type":"response.created"}),
        json!({"type":"response.in_progress"}),
        json!({"type":"response.output_item.added","item":{"type":"reasoning"}}),
        json!({"type":"response.output_item.done","item":{"type":"reasoning","summary":[],"encrypted_content":"opaque"}}),
        json!({"type":"response.output_item.added","item":{"type":"reasoning"}}),
    ] {
        stream.push(format!("data: {frame}\n\n").as_bytes(), &mut event).unwrap();
    }
    assert_eq!(stream.finish(None, &mut event).unwrap_err(), ApiErrorKind::IncompleteStream);
    assert_eq!(phases, ["已收到首包", "模型正在推理"]);
}

#[test]
fn plain_responses_distinguish_refusals_incomplete_and_failed_results() {
    let read = |v: Value| {
        StreamCollector::new(None, &Wire::Responses).finish(Some(&serde_json::to_vec(&v).unwrap()), &mut |_| {})
    };
    let output = json!([{"type":"message","content":[{"type":"refusal","refusal":"declined"}]}]);
    let (v, replay) = read(json!({"status":"completed","output":output})).unwrap();
    assert_eq!(v["choices"][0]["message"]["refusal"], "declined");
    assert_eq!(replay, Some(output));
    for (reason, finish) in [("max_output_tokens", "length"), ("content_filter", "content_filter")] {
        let (v, _) = read(json!({"status":"incomplete","output":[],"incomplete_details":{"reason":reason}})).unwrap();
        assert_eq!(v["choices"][0]["finish_reason"], finish);
    }
    assert_eq!(read(json!({"status":"incomplete","output":[]})).unwrap_err(), ApiErrorKind::MalformedResponse);
    assert!(read(json!({"status":"failed","error":{"message":"synthetic"}})).is_err());
}

#[test]
fn plain_json_passes_and_early_ends_fail() {
    let (v, _) = collect(&["  {\"choices\":[]", "}"]);
    assert_eq!(v.unwrap()["choices"], json!([]));
    assert!(collect(&["data: {\"choices\":[{\"delta\":{\"content\":\"x\"}}]}\n\n"]).0.is_err());
    assert!(collect(&["data: {\"error\":{\"message\":\"x\"}}\n\n"]).0.is_err());
}
