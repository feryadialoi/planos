//! agy (Antigravity CLI) support. `planos hook --agent agy` reads agy's hook
//! input, turns it into the Claude Code shape the rest of PlanOS reads, and
//! writes agy's answer back.
//!
//! agy's plan mode has no ExitPlanMode. The model writes its plan with
//! `write_file` to `<brain>/<conversation>/implementation_plan.md`, marked
//! `ArtifactMetadata.RequestFeedback`, then ends its turn to wait for a reply.
//! PlanOS records that write, and the Stop hook that follows holds the turn
//! open while you review: approve or request changes, and Stop answers
//! `continue` with what agy should do next.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::client;
use crate::hook::Decision;

pub const APPROVED: &str = "PlanOS: the user approved the plan in the plan page. Carry it out now, \
step by step, without asking for approval again.";

/// The hook command agy runs.
const COMMAND: &str = "planos hook --agent agy";
/// The named group PlanOS owns in agy's hooks.json.
const GROUP: &str = "planos";

/// Runs one agy hook and returns what to print on stdout.
pub fn run_hook(input: &Value) -> Result<Value> {
    let event = input["hookEventName"].as_str().unwrap_or("");
    let tool = input["toolCall"]["name"].as_str().unwrap_or("");
    match (event, tool) {
        ("PreToolUse", "ask_question") => ask(input),
        // Only ask_question is hooked before use; anything else keeps agy's own permission rules.
        ("PreToolUse", _) => Ok(json!({ "decision": "ask" })),
        ("PostToolUse", _) => {
            client::tool_event(&tool_call(input));
            Ok(json!({}))
        }
        ("PreInvocation", _) => Ok(prompt(input)),
        ("Stop", _) => stop(input),
        _ => Ok(json!({})),
    }
}

/// agy marks plan mode by starting the user's message with "/plan".
fn in_plan_mode(input: &Value) -> bool {
    input["lastUserInput"].as_str().is_some_and(|t| t.trim_start().starts_with("/plan"))
}

fn session_id(input: &Value) -> &Value {
    &input["conversationId"]
}

/// A tool call under Claude Code's names, so activity, work detection and
/// plan file writes work the same for both agents.
pub fn tool_call(input: &Value) -> Value {
    let name = input["toolCall"]["name"].as_str().unwrap_or("");
    let args = &input["toolCall"]["args"];
    let s = |k: &str| args[k].as_str().map(str::to_string);
    let file = s("TargetFile").or(s("Path")).or(s("AbsolutePath")).or(s("File"));
    let (tool, mut tool_input) = match name {
        "run_command" => ("Bash", json!({ "command": s("CommandLine"), "description": s("toolSummary") })),
        "ask_question" => ("AskUserQuestion", json!({})),
        // agy 1.5.25 reads with read_file { Path }; view_file is the older name.
        "read_file" | "view_file" => ("Read", json!({ "file_path": file })),
        n if n.contains("write") => ("Write", json!({ "file_path": file })),
        n if ["replace", "edit", "file_change"].iter().any(|k| n.contains(k)) => ("Edit", json!({ "file_path": file })),
        n => (n, json!({ "toolSummary": s("toolSummary") })),
    };
    if tool_input["description"].is_null()
        && let Some(o) = tool_input.as_object_mut() {
            o.remove("description");
        }
    let request_review = args["ArtifactMetadata"]["RequestFeedback"] == true;
    json!({
        "hook_event_name": "PostToolUse",
        "session_id": session_id(input),
        "cwd": input["cwd"],
        "tool_name": tool,
        "tool_input": tool_input,
        "permission_mode": if in_plan_mode(input) { "plan" } else { "default" },
        "agent": "agy",
        "request_review": request_review,
    })
}

/// Whether `path` is agy's plan artifact.
pub fn is_plan_path(path: &str) -> bool {
    path.contains("/brain/") && path.ends_with("/implementation_plan.md")
}

/// ask_question, in plan mode: the question form. agy's tool has no answers
/// field, so the answers go back as the reason the call was declined.
fn ask(input: &Value) -> Result<Value> {
    if !in_plan_mode(input) {
        return Ok(json!({ "decision": "allow" }));
    }
    let questions: Vec<Value> = input["toolCall"]["args"]["questions"]
        .as_array()
        .map(|qs| qs.iter().map(question).collect())
        .unwrap_or_default();
    let claude = json!({
        "session_id": session_id(input), "cwd": input["cwd"], "agent": "agy",
        "tool_input": { "questions": questions },
    });
    match client::ask_decision(&claude)? {
        Decision::Answers { answers } => Ok(json!({ "decision": "deny", "reason": answers_text(&answers) })),
        _ => Ok(json!({ "decision": "allow" })),
    }
}

/// One agy question (`options` as plain strings) in Claude Code's shape.
fn question(q: &Value) -> Value {
    let options: Vec<Value> = q["options"]
        .as_array()
        .map(|os| os.iter().filter_map(|o| o.as_str().map(|l| json!({ "label": l }))).collect())
        .unwrap_or_default();
    json!({ "question": q["question"], "options": options, "multiSelect": q["is_multi_select"] == true })
}

fn answers_text(answers: &serde_json::Map<String, Value>) -> String {
    let mut out = "The user answered these questions in PlanOS. Use the answers and do not ask them again:\n".to_string();
    for (q, a) in answers {
        out.push_str(&format!("- {q}\n  Answer: {}\n", a.as_str().unwrap_or_default()));
    }
    out
}

/// PreInvocation: comments queued in the page go with your next message.
fn prompt(input: &Value) -> Value {
    let body = json!({ "session_id": session_id(input) });
    match client::quick_context("/api/hook/prompt", &body) {
        Some(text) => json!({ "injectSteps": [{ "systemMessage": { "systemMessage": text } }] }),
        None => json!({}),
    }
}

/// Stop: open the review of a plan agy wrote for feedback, or ask for the
/// plan check once the approved work looks finished.
fn stop(input: &Value) -> Result<Value> {
    let last = input["transcriptPath"].as_str().map(Path::new).and_then(last_reply).unwrap_or_default();
    // agy marks the whole turn after a Stop `continue` as a continuation, and
    // the approved work runs in one, so it is no loop guard here: the
    // service asks for the plan check once.
    let body = json!({ "session_id": session_id(input), "stop_hook_active": false, "last_assistant_message": last });
    let Some(v) = client::quick("/api/hook/stop", &body) else { return Ok(json!({ "decision": "" })) };
    if let Some(review) = v.get("review").filter(|r| r.is_object()) {
        let plan_path = review["plan_path"].clone();
        let claude = json!({
            "session_id": session_id(input), "cwd": input["cwd"], "agent": "agy",
            "tool_input": { "plan": review["plan"], "planFilePath": plan_path },
        });
        return Ok(match client::review_decision(&claude)? {
            Some(Decision::Approve { .. }) => json!({ "decision": "continue", "reason": APPROVED }),
            Some(Decision::Changes { feedback }) => json!({ "decision": "continue", "reason": feedback }),
            _ => json!({ "decision": "" }),
        });
    }
    Ok(match v["context"].as_str() {
        Some(text) => json!({ "decision": "continue", "reason": text }),
        None => json!({ "decision": "" }),
    })
}

/// The model's last reply in agy's transcript (one JSON step per line).
fn last_reply(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().rev().find_map(|l| {
        let v: Value = serde_json::from_str(l).ok()?;
        (v["type"] == "PLANNER_RESPONSE").then(|| v["content"].as_str().map(str::to_string)).flatten().filter(|c| !c.trim().is_empty())
    })
}

// ---------- setup ----------

/// agy's user hooks file.
pub fn hooks_file() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".gemini/config/hooks.json"))
}

/// PlanOS's hook group for agy. The review and question hooks wait for you,
/// so their timeout is a day, like the Claude Code plugin's.
fn group() -> Value {
    let h = |timeout: u64| json!({ "type": "command", "command": COMMAND, "timeout": timeout });
    json!({
        "PreToolUse": [{ "matcher": "ask_question", "hooks": [h(86400)] }],
        "PostToolUse": [{ "matcher": "*", "hooks": [h(10)] }],
        "PreInvocation": [h(10)],
        "Stop": [h(86400)],
    })
}

/// Adds (or removes) the `planos` group in agy's hooks.json, keeping every
/// other group as it is. Returns whether the file changed.
/// Whether the hooks file at `path` holds PlanOS's group.
pub fn has_hooks(path: &Path) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v.get(GROUP).is_some())
}

pub fn setup(path: &Path, remove: bool) -> Result<bool> {
    let mut doc: Value = match std::fs::read_to_string(path) {
        Ok(t) if !t.trim().is_empty() => serde_json::from_str(&t).with_context(|| format!("{} is not valid JSON", path.display()))?,
        Ok(_) => json!({}),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => json!({}),
        Err(e) => return Err(e).with_context(|| format!("read {}", path.display())),
    };
    let obj = doc.as_object_mut().with_context(|| format!("{} is not a JSON object", path.display()))?;
    let changed = if remove {
        obj.remove(GROUP).is_some()
    } else {
        let g = group();
        let same = obj.get(GROUP) == Some(&g);
        obj.insert(GROUP.into(), g);
        !same
    };
    if changed {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.planos-tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(&doc)? + "\n")?;
        std::fs::rename(&tmp, path).with_context(|| format!("write {}", path.display()))?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str, args: Value, user: &str) -> Value {
        json!({
            "hookEventName": "PostToolUse", "conversationId": "conv1", "cwd": "/w",
            "lastUserInput": user, "toolCall": { "name": name, "args": args },
        })
    }

    #[test]
    fn plan_artifact_write_becomes_a_plan_write_asking_for_review() {
        let v = tool_call(&call(
            "write_file",
            json!({ "Path": "/h/.gemini/antigravity-cli/brain/conv1/implementation_plan.md", "Content": "# P",
                    "ArtifactMetadata": { "RequestFeedback": true } }),
            "/plan add a file",
        ));
        assert_eq!(v["session_id"], "conv1");
        assert_eq!(v["tool_name"], "Write");
        assert_eq!(v["tool_input"]["file_path"], "/h/.gemini/antigravity-cli/brain/conv1/implementation_plan.md");
        assert_eq!(v["permission_mode"], "plan");
        assert_eq!(v["request_review"], true);
        assert!(is_plan_path(v["tool_input"]["file_path"].as_str().unwrap()));
        assert!(!is_plan_path("/w/implementation_plan.md"));
    }

    #[test]
    fn commands_and_other_tools_keep_their_summary() {
        let v = tool_call(&call("run_command", json!({ "CommandLine": "ls", "toolSummary": "List files" }), "go"));
        assert_eq!(v["tool_name"], "Bash");
        assert_eq!(v["tool_input"], json!({ "command": "ls", "description": "List files" }));
        assert_eq!(v["permission_mode"], "default");
        // Captured from agy 1.5.25: read_file and edit_file both name the file in Path.
        let v = tool_call(&call("read_file", json!({ "Path": "/w/notes.txt" }), "go"));
        assert_eq!(v["tool_name"], "Read");
        assert_eq!(crate::hook::activity_summary("Read", &v["tool_input"]).as_deref(), Some("/w/notes.txt"));
        let v = tool_call(&call("edit_file", json!({ "Path": "/w/notes.txt", "Target": "hello", "Replacement": "hi" }), "go"));
        assert_eq!(v["tool_name"], "Edit");
        assert_eq!(v["tool_input"]["file_path"], "/w/notes.txt");
        let v = tool_call(&call("grep_search", json!({ "toolSummary": "Find uses" }), "go"));
        assert_eq!(v["tool_name"], "grep_search");
        assert_eq!(crate::hook::activity_summary("grep_search", &v["tool_input"]).as_deref(), Some("Find uses"));
    }

    #[test]
    fn questions_take_claude_code_shape_and_answers_go_back_as_text() {
        let q = question(&json!({ "question": "Tone?", "options": ["Concise", "Warm"], "is_multi_select": false }));
        assert_eq!(q, json!({ "question": "Tone?", "options": [{ "label": "Concise" }, { "label": "Warm" }], "multiSelect": false }));
        let mut a = serde_json::Map::new();
        a.insert("Tone?".into(), json!("Concise"));
        assert!(answers_text(&a).contains("- Tone?\n  Answer: Concise\n"));
    }

    #[test]
    fn questions_outside_plan_mode_are_left_alone() {
        let mut input = call("ask_question", json!({ "questions": [] }), "hello");
        input["hookEventName"] = json!("PreToolUse");
        assert_eq!(run_hook(&input).unwrap(), json!({ "decision": "allow" }));
    }

    #[test]
    fn last_reply_reads_the_newest_model_answer() {
        let dir = std::env::temp_dir().join(format!("planos-agy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("t.jsonl");
        std::fs::write(
            &f,
            "{\"type\":\"PLANNER_RESPONSE\",\"content\":\"first\"}\n{\"type\":\"PLANNER_RESPONSE\",\"content\":\"## Plan check\"}\n{\"type\":\"GENERIC\",\"content\":\"Created file.\"}\n",
        )
        .unwrap();
        assert_eq!(last_reply(&f).as_deref(), Some("## Plan check"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn setup_adds_and_removes_only_its_group() {
        let dir = std::env::temp_dir().join(format!("planos-agy-setup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let f = dir.join("hooks.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&f, r#"{"memoryos": {"Stop": [{"command": "memoryos hook stop"}]}}"#).unwrap();
        assert!(setup(&f, false).unwrap());
        assert!(!setup(&f, false).unwrap(), "a second setup changes nothing");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert_eq!(v["memoryos"]["Stop"][0]["command"], "memoryos hook stop");
        assert_eq!(v["planos"]["Stop"][0]["command"], COMMAND);
        assert_eq!(v["planos"]["PreToolUse"][0]["matcher"], "ask_question");
        assert!(setup(&f, true).unwrap());
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&f).unwrap()).unwrap();
        assert!(v.get("planos").is_none());
        assert!(v.get("memoryos").is_some());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
