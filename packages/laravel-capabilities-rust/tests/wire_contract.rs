//! RS-003: every case in `contract/wire/v1/cases/` replays through `Api::handle` and passes.

mod common;

use std::collections::HashMap;

use common::{Harness, harness, match_body, read_fixture, user};
use laravel_capabilities::ApiRequest;
use serde_json::{Map, Value};

const REFERENCE: [&str; 6] = [
    "ref-echo",
    "ref-create",
    "ref-http-only",
    "ref-forbidden",
    "ref-domain-error",
    "ref-bad-output",
];

#[tokio::test]
async fn every_wire_case_replays_through_api_handle() {
    let dir = common::fixture_path("cases");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("the cases directory exists")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.ends_with(".json"))
        .collect();
    names.sort();
    assert!(
        names.len() >= 22,
        "expected every v1 case, found {}",
        names.len()
    );

    let mut failures = Vec::new();
    for file in &names {
        let case = read_fixture(&format!("cases/{file}"));
        let name = case["name"].as_str().unwrap_or_default();
        assert_eq!(
            format!("{name}.json"),
            *file,
            "a case file is named after its case"
        );
        failures.extend(
            replay(&case)
                .await
                .into_iter()
                .map(|e| format!("{name}: {e}")),
        );
    }

    assert!(
        failures.is_empty(),
        "wire cases failed:\n{}",
        failures.join("\n")
    );
}

async fn replay(case: &Value) -> Vec<String> {
    let h = harness();
    let mut tokens: HashMap<String, String> = HashMap::new();
    if let Some(given) = case["given"]["tokens"].as_object() {
        for (name, spec) in given {
            let id = spec["user"].as_i64().expect("a token names a user id");
            let caller = spec["caller"].as_str().expect("a token names a caller");
            tokens.insert(name.clone(), h.tokens.issue(user(id), caller, None));
        }
    }

    let case_name = case["name"].as_str().unwrap_or_default().to_string();
    let mut keys: HashMap<String, String> = HashMap::new();
    let mut sent: Vec<Map<String, Value>> = Vec::new();
    let mut errors = Vec::new();

    for (index, step) in case["steps"]
        .as_array()
        .expect("a case has steps")
        .iter()
        .enumerate()
    {
        if let Some(names) = step["before"]["deny_authorize"].as_array() {
            for name in names {
                h.probe.deny(name.as_str().unwrap_or_default());
            }
        }

        let request = resolve_request(
            step["request"].as_object().expect("a step has a request"),
            &sent,
        );
        sent.push(request.clone());
        let request = substitute(&Value::Object(request), &case_name, &mut keys);

        let response = h.api.handle(to_api_request(&request, &tokens)).await;

        let expect = &step["expect"];
        if let Some(status) = expect["status"].as_u64()
            && u64::from(response.status) != status
        {
            errors.push(format!(
                "step {index}: status {} != {status}; body {}",
                response.status, response.body
            ));
        }
        if !expect["body"].is_null() {
            for e in match_body(&expect["body"], &response.body) {
                errors.push(format!("step {index}: {e}; body {}", response.body));
            }
        }
    }

    if let Some(runs) = case["runs"].as_object() {
        for (name, count) in runs {
            let want = count.as_u64().unwrap_or_default() as usize;
            let got = h.probe.runs(name);
            if got != want {
                errors.push(format!("runs[{name}]: {got} != {want}"));
            }
        }
    }
    if h.probe.runs("ref-forbidden") != 0 {
        errors.push("ref-forbidden's run was called".to_string());
    }
    errors.extend(unknown_runs(&h));
    errors
}

fn unknown_runs(h: &Harness) -> Vec<String> {
    let known: usize = REFERENCE.iter().map(|name| h.probe.runs(name)).sum();
    if known == h.probe.total_runs() {
        Vec::new()
    } else {
        vec!["run was called on a capability outside the reference catalog".to_string()]
    }
}

/// `same_as_step` repeats an earlier request; any other field next to it replaces that field.
fn resolve_request(
    request: &Map<String, Value>,
    sent: &[Map<String, Value>],
) -> Map<String, Value> {
    let Some(base) = request.get("same_as_step").and_then(Value::as_u64) else {
        return request.clone();
    };
    let mut resolved = sent[base as usize].clone();
    for (field, value) in request {
        if field != "same_as_step" {
            resolved.insert(field.clone(), value.clone());
        }
    }
    resolved
}

/// `{{key:NAME}}` is generated once per case and reused by every step that names it.
fn substitute(value: &Value, case: &str, keys: &mut HashMap<String, String>) -> Value {
    match value {
        Value::String(s) => match s
            .strip_prefix("{{key:")
            .and_then(|rest| rest.strip_suffix("}}"))
        {
            Some(name) => {
                let next = keys.len();
                let key = keys
                    .entry(name.to_string())
                    .or_insert_with(|| format!("{case}.{name}.{next}"));
                Value::String(key.clone())
            }
            None => value.clone(),
        },
        Value::Array(items) => {
            Value::Array(items.iter().map(|v| substitute(v, case, keys)).collect())
        }
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), substitute(v, case, keys)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// A token named in `given.tokens` is its issued credential; any other name, or none, is an
/// unknown credential.
fn to_api_request(request: &Value, tokens: &HashMap<String, String>) -> ApiRequest {
    let method = request["method"].as_str().expect("a request has a method");
    let path = request["path"].as_str().expect("a request has a path");
    let mut api = ApiRequest::new(method, path);
    if let Some(token) = request["token"].as_str() {
        let credential = tokens
            .get(token)
            .cloned()
            .unwrap_or_else(|| token.to_string());
        api = api.with_bearer(&credential);
    }
    if let Some(headers) = request["headers"].as_object() {
        for (name, value) in headers {
            api = api.with_header(name, value.as_str().unwrap_or_default());
        }
    }
    if !request["body"].is_null() {
        api = api.with_body(request["body"].clone());
    }
    api
}
