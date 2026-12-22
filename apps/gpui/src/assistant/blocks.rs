//! The fenced blocks the model writes, parsed as `packages/k8s/src/actionBlocks.ts`
//! does: ```action (a button that runs a change after confirmation), ```question
//! (options the user picks from), ```alert (a suggested alert rule) and
//! ```watch (something the app keeps checking after the turn, `watch.rs`). The
//! display text has them stripped.

use serde_json::Value;

/// One ```action block. `raw` is the model's JSON, with `manifest`/`content`
/// attached from the paired block for applyManifest/proposeRepoFix.
#[derive(Debug, Clone)]
pub struct SuggestedAction {
    pub label: String,
    pub kind: String,
    pub raw: Value,
}

impl SuggestedAction {
    /// Whether it can join a batch (`isBatchable`, via the actions module).
    pub fn batchable(&self) -> bool {
        serde_json::from_value::<crate::actions::Action>(self.raw.clone()).is_ok_and(|a| crate::actions::is_batchable(&a))
    }

    /// Destructive when the model says so or the kind always is.
    pub fn destructive(&self) -> bool {
        self.raw["destructive"] == true
            || ["deletePod", "deleteWorkload", "deleteNamespace", "deleteResource", "drain", "purge"].contains(&self.kind.as_str())
    }
}

#[derive(Debug, Clone)]
pub struct QuestionField {
    pub name: String,
    pub label: Option<String>,
    pub placeholder: Option<String>,
    pub required: bool,
}

#[derive(Debug, Clone)]
pub struct QuestionOption {
    pub label: String,
    pub value: Option<String>,
    pub fields: Vec<QuestionField>,
}

#[derive(Debug, Clone)]
pub struct SuggestedQuestion {
    pub question: String,
    pub options: Vec<QuestionOption>,
}

#[derive(Debug, Clone)]
pub struct SuggestedAlert {
    pub label: String,
    pub raw: Value,
}

/// One ```watch block: `spec` is None when the JSON doesn't make a valid
/// watch (the card says so rather than quietly showing nothing).
#[derive(Debug, Clone)]
pub struct SuggestedWatch {
    pub label: String,
    pub spec: Option<super::watch::Spec>,
}

#[derive(Debug, Clone, Default)]
pub struct Parsed {
    pub display: String,
    pub actions: Vec<SuggestedAction>,
    pub questions: Vec<SuggestedQuestion>,
    pub alerts: Vec<SuggestedAlert>,
    pub watches: Vec<SuggestedWatch>,
}

/// A fenced block: its info string, body, and byte span in the source.
struct Fence<'a> {
    info: &'a str,
    body: &'a str,
    start: usize,
    end: usize,
}

/// Every top-level ``` fence, in order. An unterminated fence (still streaming)
/// is left out, so a half-written action block never becomes a button.
fn fences(md: &str) -> Vec<Fence<'_>> {
    let mut out = Vec::new();
    let mut pos = 0;
    while let Some(off) = md[pos..].find("```") {
        let start = pos + off;
        let line_start = md[..start].rfind('\n').map_or(0, |i| i + 1);
        if !md[line_start..start].trim().is_empty() {
            pos = start + 3;
            continue;
        }
        let Some(nl) = md[start..].find('\n') else { break };
        let info = md[start + 3..start + nl].trim();
        let body_start = start + nl + 1;
        // The closing fence is "\n```" (or the body is empty and starts with it).
        let close = if md[body_start..].starts_with("```") {
            Some(body_start)
        } else {
            md[body_start..].find("\n```").map(|i| body_start + i + 1)
        };
        let Some(close) = close else { break };
        let body = &md[body_start..close.saturating_sub(1).max(body_start)];
        let end = close + 3;
        out.push(Fence { info, body, start, end });
        pos = end;
    }
    out
}

fn str_of(v: &Value, k: &str) -> Option<String> {
    v[k].as_str().map(String::from)
}

/// A block's JSON as a list of objects: one object, an array of them, or
/// several objects one after another (models sometimes put two actions in
/// one block).
fn json_items(body: &str) -> Vec<Value> {
    let body = body.trim();
    if let Ok(v) = serde_json::from_str::<Value>(body) {
        return match v {
            Value::Array(a) => a.into_iter().filter(Value::is_object).collect(),
            Value::Object(_) => vec![v],
            _ => Vec::new(),
        };
    }
    let items: Result<Vec<Value>, _> = serde_json::Deserializer::from_str(body).into_iter::<Value>().collect();
    items.map(|v| v.into_iter().filter(Value::is_object).collect()).unwrap_or_default()
}

pub fn parse(md: &str) -> Parsed {
    let fs = fences(md);
    let mut p = Parsed::default();
    let mut drop: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < fs.len() {
        let f = &fs[i];
        let gap_to_next = |j: usize| fs.get(j).filter(|n| md[f.end..n.start].trim().is_empty());
        match f.info {
            "action" if json_items(f.body).len() > 1 => {
                // Several actions in one block: one button each (no paired
                // yaml/content block, which only follows a single action).
                drop.push((f.start, f.end));
                for raw in json_items(f.body) {
                    if let (Some(label), Some(kind)) = (raw["label"].as_str(), raw["kind"].as_str()) {
                        if kind != "applyManifest" && kind != "proposeRepoFix" {
                            p.actions.push(SuggestedAction { label: label.into(), kind: kind.into(), raw });
                        }
                    }
                }
            }
            "action" => {
                drop.push((f.start, f.end));
                let json: Option<Value> = json_items(f.body).pop();
                let ok = json.as_ref().is_some_and(|j| j["label"].is_string() && j["kind"].is_string());
                if let (true, Some(mut raw)) = (ok, json) {
                    let kind = raw["kind"].as_str().unwrap_or("").to_string();
                    let paired = match kind.as_str() {
                        "applyManifest" => gap_to_next(i + 1).filter(|n| n.info == "yaml" || n.info == "yml").map(|n| ("manifest", n)),
                        "proposeRepoFix" => gap_to_next(i + 1).map(|n| ("content", n)),
                        _ => None,
                    };
                    let needs_pair = kind == "applyManifest" || kind == "proposeRepoFix";
                    if let Some((field, n)) = paired {
                        raw[field] = Value::String(n.body.to_string());
                        drop.push((n.start, n.end));
                        i += 1;
                    }
                    if !needs_pair || paired.is_some() {
                        p.actions.push(SuggestedAction { label: raw["label"].as_str().unwrap_or("").into(), kind, raw });
                    }
                }
            }
            "question" => {
                drop.push((f.start, f.end));
                if let Ok(j) = serde_json::from_str::<Value>(f.body.trim()) {
                    if let (Some(q), Some(opts)) = (j["question"].as_str(), j["options"].as_array()) {
                        let options: Vec<QuestionOption> = opts
                            .iter()
                            .filter_map(|o| {
                                Some(QuestionOption {
                                    label: o["label"].as_str()?.to_string(),
                                    value: str_of(o, "value"),
                                    fields: o["fields"]
                                        .as_array()
                                        .into_iter()
                                        .flatten()
                                        .filter_map(|f| {
                                            Some(QuestionField {
                                                name: f["name"].as_str()?.to_string(),
                                                label: str_of(f, "label"),
                                                placeholder: str_of(f, "placeholder"),
                                                required: f["required"].as_bool().unwrap_or(true),
                                            })
                                        })
                                        .collect(),
                                })
                            })
                            .collect();
                        if !options.is_empty() {
                            p.questions.push(SuggestedQuestion { question: q.into(), options });
                        }
                    }
                }
            }
            "alert" => {
                drop.push((f.start, f.end));
                if let Ok(j) = serde_json::from_str::<Value>(f.body.trim()) {
                    if j["label"].is_string() && j["text"].is_string() && j["target"].is_object() && j["condition"].is_object() {
                        p.alerts.push(SuggestedAlert { label: j["label"].as_str().unwrap_or("").into(), raw: j });
                    }
                }
            }
            "watch" => {
                drop.push((f.start, f.end));
                let items = json_items(f.body);
                if items.is_empty() {
                    p.watches.push(SuggestedWatch { label: "Watch".into(), spec: None });
                }
                for j in items {
                    let spec = super::watch::Spec::from_json(&j);
                    let label = j["label"].as_str().map(String::from).unwrap_or_else(|| "Watch".into());
                    p.watches.push(SuggestedWatch { label, spec });
                }
            }
            _ => {}
        }
        i += 1;
    }
    let mut display = String::with_capacity(md.len());
    let mut last = 0;
    for (s, e) in drop {
        display.push_str(&md[last..s]);
        last = e;
    }
    display.push_str(&md[last..]);
    // An unterminated action/question/alert fence is still being written: hide it.
    for tag in ["```action", "```question", "```alert", "```watch"] {
        if let Some(i) = display.rfind(tag) {
            // Only a fence at the start of a line; ``` quoted mid-sentence is prose.
            let at_line_start = i == 0 || display[..i].ends_with('\n');
            if at_line_start && !display[i + tag.len()..].contains("\n```") {
                display.truncate(i);
            }
        }
    }
    while display.contains("\n\n\n") {
        display = display.replace("\n\n\n", "\n\n");
    }
    p.display = display.trim().to_string();
    p
}

/// The message sent back when the user answers a question block
/// (`buildQuestionAnswer`): the question, the choice, then one line per filled field.
pub fn question_answer(question: &str, option: &QuestionOption, values: &[(String, String)]) -> String {
    let mut lines = vec![format!("> {question}"), option.value.clone().unwrap_or_else(|| option.label.clone())];
    for f in &option.fields {
        if let Some((_, v)) = values.iter().find(|(n, _)| n == &f.name) {
            if !v.trim().is_empty() {
                lines.push(format!("{}: {v}", f.name));
            }
        }
    }
    lines.join("\n")
}

/// The hidden message that tells the model how its approved action went
/// (`chatFeedback` in apps/web/src/panels/chat/workloadResultReport.ts).
pub fn action_feedback(command: &str, code: i32, stdout: &str, stderr: &str) -> String {
    let clip = clip_body;
    if code == 0 {
        [
            "[Rigel executed the action you proposed — the user approved it.]",
            "Command:",
            command,
            "Status: success",
            "Output:",
            &clip(stdout, "(no output)"),
            "",
            "Continue the task: if this completes what the user asked, confirm briefly; otherwise proceed with the next step.",
        ]
        .join("\n")
    } else {
        [
            "[Rigel ran the action you proposed — the user approved it — but it FAILED.]",
            "Command:",
            command,
            &format!("Exit code: {code}"),
            "Error:",
            &clip(stderr, "(no stderr)"),
            "Output:",
            &clip(stdout, "(no output)"),
            "",
            "Diagnose the failure and propose a corrected next step.",
        ]
        .join("\n")
    }
}

fn clip_body(s: &str, fallback: &str) -> String {
    let t = s.trim();
    if t.is_empty() {
        return fallback.to_string();
    }
    if t.len() <= 4000 {
        return t.to_string();
    }
    let mut cut = 4000;
    while !t.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}\n…(truncated)", &t[..cut])
}

/// One executed action of a batch: the previewed command and its result.
pub struct BatchRun {
    pub command: String,
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// The single hidden message after a batch ran (`batchFeedback`).
pub fn batch_feedback(ran: &[BatchRun], skipped: &[String]) -> String {
    let mut lines = vec!["[Rigel ran a queue of actions you proposed — the user approved and ran them together.]".to_string(), String::new()];
    for r in ran {
        if r.code == 0 {
            lines.push(format!("• success: {}\n  output: {}", r.command, clip_body(&r.stdout, "(no output)")));
        } else {
            lines.push(format!(
                "• FAILED (exit {}): {}\n  error: {}\n  output: {}",
                r.code,
                r.command,
                clip_body(&r.stderr, "(no stderr)"),
                clip_body(&r.stdout, "(no output)")
            ));
        }
    }
    if !skipped.is_empty() {
        lines.push(String::new());
        lines.push("Stopped after a failure — these queued actions were NOT run:".into());
        for c in skipped {
            lines.push(format!("• {c}"));
        }
    }
    lines.push(String::new());
    lines.push(if ran.iter().any(|r| r.code != 0) {
        "Diagnose the failure and propose a corrected next step for the remaining work.".into()
    } else {
        "Continue the task: confirm completion briefly, or proceed with the next step.".into()
    });
    lines.join("\n")
}

/// The hidden message after "Approve all" ran a reply's actions (`chat/approve.rs`).
/// `not_run` were stopped before they started; `held` need the user's click.
pub fn approved_feedback(ran: &[BatchRun], not_run: &[String], held: &[String]) -> String {
    let mut lines = vec!["[Rigel ran the actions you proposed without a click, because the user turned on Approve all for this chat.]".to_string(), String::new()];
    for r in ran {
        if r.code == 0 {
            lines.push(format!("• success: {}\n  output: {}", r.command, clip_body(&r.stdout, "(no output)")));
        } else {
            lines.push(format!("• FAILED (exit {}): {}\n  error: {}", r.code, r.command, clip_body(&r.stderr, "(no stderr)")));
        }
    }
    let mut list = |head: &str, items: &[String]| {
        if !items.is_empty() {
            lines.push(String::new());
            lines.push(head.into());
            lines.extend(items.iter().map(|c| format!("• {c}")));
        }
    };
    list("NOT run, because something came first:", not_run);
    list("WAITING for the user's click on the buttons you already raised. Don't raise them again and don't work around them; Rigel tells you when they have run:", held);
    lines.push(String::new());
    lines.push(if ran.iter().any(|r| r.code != 0) {
        "Diagnose the failure, then raise a corrected step for the remaining work.".into()
    } else if !held.is_empty() {
        "Say in one or two lines what was done and what is waiting for the user, then end your reply.".into()
    } else {
        "Check that it worked, then raise the next step the user asked for. If everything they asked for is done, say so briefly and raise nothing more.".into()
    });
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_questions_and_alerts() {
        let md = "Restart it.\n\n```action\n{\"label\":\"Restart api\",\"kind\":\"restart\",\"name\":\"api\",\"namespace\":\"prod\"}\n```\n\n```bash\nkubectl get pods\n```\n\n```question\n{\"question\":\"Which?\",\"options\":[{\"label\":\"A\"},{\"label\":\"B\",\"value\":\"b\",\"fields\":[{\"name\":\"n\"}]}]}\n```\n";
        let p = parse(md);
        assert_eq!(p.actions.len(), 1);
        assert_eq!(p.actions[0].raw["name"], "api");
        assert_eq!(p.questions[0].options[1].fields[0].name, "n");
        assert!(p.display.contains("```bash") && !p.display.contains("```action") && !p.display.contains("question"));
    }

    #[test]
    fn apply_manifest_takes_its_yaml() {
        let md = "```action\n{\"label\":\"Apply\",\"kind\":\"applyManifest\"}\n```\n```yaml\nkind: ConfigMap\n```\nafter";
        let p = parse(md);
        assert_eq!(p.actions[0].raw["manifest"], "kind: ConfigMap");
        assert_eq!(p.display, "after");
        let lone = parse("```action\n{\"label\":\"Apply\",\"kind\":\"applyManifest\"}\n```\n");
        assert!(lone.actions.is_empty());
    }

    #[test]
    fn several_actions_in_one_block() {
        let a = r#"{"label":"Restart web","kind":"restart","name":"web","namespace":"apps"}"#;
        let b = r#"{"label":"Scale api","kind":"scale","name":"api","namespace":"apps","replicas":2}"#;
        for body in [format!("[{a},{b}]"), format!("{a}\n{b}"), format!("{a}\n\n{b}\n")] {
            let p = parse(&format!("Two fixes:\n\n```action\n{body}\n```\n"));
            assert_eq!(p.display, "Two fixes:");
            assert_eq!(p.actions.iter().map(|a| a.label.as_str()).collect::<Vec<_>>(), ["Restart web", "Scale api"]);
        }
        let p = parse(&format!("```action\n[{a}]\n```\n"));
        assert_eq!(p.actions.len(), 1);
    }

    #[test]
    fn watch_blocks() {
        let md = "Started.\n\n```watch\n{\"label\":\"Backup\",\"command\":\"kubectl get backup b\",\"done\":[\"completed\"]}\n```\n\n```watch\n{\"label\":\"Broken\"}\n```\n";
        let p = parse(md);
        assert_eq!(p.display, "Started.");
        assert_eq!(p.watches.len(), 2);
        assert!(p.watches[0].spec.is_some() && p.watches[1].spec.is_none());
        assert_eq!(parse("Hi\n```watch\n{\"label\"").display, "Hi");
        assert_eq!(parse("I can't add a ```watch block here.").display, "I can't add a ```watch block here.");
    }

    #[test]
    fn half_written_blocks_stay_hidden() {
        let p = parse("Doing it.\n\n```action\n{\"label\":\"Re");
        assert!(p.actions.is_empty());
        assert_eq!(p.display, "Doing it.");
    }

    #[test]
    fn destructive_and_answers() {
        let a = SuggestedAction { label: "x".into(), kind: "deletePod".into(), raw: serde_json::json!({"destructive": false}) };
        assert!(a.destructive());
        let o = QuestionOption { label: "Yes".into(), value: None, fields: vec![QuestionField { name: "ns".into(), label: None, placeholder: None, required: true }] };
        assert_eq!(question_answer("Go?", &o, &[("ns".into(), "prod".into())]), "> Go?\nYes\nns: prod");
    }

    #[test]
    fn batch_feedback_matches_web() {
        let ran = [
            BatchRun { command: "kubectl a".into(), code: 0, stdout: "ok".into(), stderr: String::new() },
            BatchRun { command: "kubectl b".into(), code: 1, stdout: String::new(), stderr: "boom".into() },
        ];
        assert_eq!(
            batch_feedback(&ran, &["kubectl c".into()]),
            "[Rigel ran a queue of actions you proposed — the user approved and ran them together.]\n\n• success: kubectl a\n  output: ok\n• FAILED (exit 1): kubectl b\n  error: boom\n  output: (no output)\n\nStopped after a failure — these queued actions were NOT run:\n• kubectl c\n\nDiagnose the failure and propose a corrected next step for the remaining work."
        );
    }
}
