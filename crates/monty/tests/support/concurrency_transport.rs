//! Public async acceptance transport: no guest prelude or source rewriting.
use std::{collections::HashSet, env, fs, path::Path};

use monty::{Dump, MontyRepl, ReplProgress, Session, SessionRef, dump};
use monty_types::{
    CompileOptions, ExtFunctionResult, ModuleFile, MontyException, MontyObject, OsFunctionCall, PrintWriter,
    ResourceTracker,
    unstable::{MontyGraph, MontyNode, NodeId, graph_parts},
};
use serde_json::{Value, json};

fn start(source: &str) -> ReplProgress {
    let repl = MontyRepl::new(
        "concurrent_io.py",
        ResourceTracker::default(),
        CompileOptions::default(),
    );
    let progress = repl
        .feed_start(
            &fs::read_to_string(source).unwrap(),
            vec![("exchange".into(), MontyObject::function("exchange", None))],
            PrintWriter::Stdout,
        )
        .unwrap();
    // Serve only the fixture's cleanup library. Never resolve a guest-supplied path on disk.
    let ReplProgress::OsCall(call) = progress else {
        return progress;
    };
    if matches!(call.function_call, OsFunctionCall::ReadText(_)) {
        return ReplProgress::OsCall(call);
    }
    assert!(matches!(&call.function_call, OsFunctionCall::Import(args) if args.module == "cleanup"));
    let file = ModuleFile {
        path: "/cleanup.py".to_owned(),
        source: fs::read_to_string(Path::new(source).with_file_name("cleanup.py")).unwrap(),
    };
    call.resume(ExtFunctionResult::ModuleFile(file), PrintWriter::Stdout)
        .unwrap()
}

fn resume(progress: ReplProgress, batch: &Value) -> ReplProgress {
    if batch.get("ack").is_some() {
        let ReplProgress::FunctionCall(call) = progress else {
            panic!("call acknowledgement")
        };
        return call.resume_pending(PrintWriter::Stdout).unwrap();
    }
    if let ReplProgress::OsCall(call) = progress {
        assert!(matches!(call.function_call, OsFunctionCall::ReadText(_)));
        let [reply] = batch["results"].as_array().unwrap().as_slice() else {
            panic!("expected one read_text reply")
        };
        assert_eq!(reply["id"], call.call_id);
        let text = MontyObject::string(reply["value"].as_str().unwrap());
        return call.resume(text, PrintWriter::Stdout).unwrap();
    }
    let cancel = batch.get("cancel").map(|value| value.as_str().unwrap().to_owned());
    let results = batch
        .get("results")
        .unwrap_or(batch)
        .as_array()
        .unwrap()
        .iter()
        .map(|reply| {
            (
                u32::try_from(reply["id"].as_u64().unwrap()).unwrap(),
                ExtFunctionResult::Return(MontyObject::string(reply["value"].as_str().unwrap())),
            )
        })
        .collect();
    progress
        .into_resolve_futures()
        .unwrap()
        .resume_native(results, cancel, PrintWriter::Stdout)
        .unwrap()
}

fn boundary(mut progress: ReplProgress, step: bool) -> (ReplProgress, Value) {
    if step && let ReplProgress::FunctionCall(call) = &progress {
        let view = json!({"call":{"id":call.call_id,"label":call.args.arg(0).unwrap().as_str().unwrap()}});
        return (progress, view);
    }
    let mut calls = Vec::new();
    while let ReplProgress::FunctionCall(call) = progress {
        assert_eq!(call.function_name, "exchange");
        calls.push(json!({"id": call.call_id, "label": call.args.arg(0).unwrap().as_str().unwrap()}));
        progress = call.resume_pending(PrintWriter::Stdout).unwrap();
    }
    let view = match &progress {
        ReplProgress::OsCall(call) => {
            assert!(matches!(call.function_call, OsFunctionCall::ReadText(_)));
            json!({"call": {"id": call.call_id, "label": call.function_call.name()}})
        }
        ReplProgress::ResolveFutures(pending) => {
            let mut ids = pending.pending_call_ids().to_vec();
            ids.sort_unstable();
            json!({"calls": calls, "pending": ids})
        }
        ReplProgress::Complete { value, .. } => {
            json!({"complete": if let Some(text) = value.as_ref().as_str() {
                serde_json::from_str::<Value>(text).unwrap()
            } else { decode_cancel(value) }})
        }
        other => panic!("unexpected {other:?}"),
    };
    (progress, view)
}

/// Decode exactly the bounded cancellation schema from checked raw pairs.
fn decode_cancel(value: &MontyObject) -> Value {
    #[derive(Clone, Copy)]
    enum RecordKind {
        Outcome,
        Summary,
        ChainLink,
    }

    fn record(graph: &MontyGraph, id: NodeId, kind: RecordKind) -> Value {
        let MontyNode::Dict(pairs) = graph.nodes().get(id.index()).expect("record reference") else {
            panic!("expected dict");
        };
        let keys: &[&str] = match kind {
            RecordKind::Outcome => &[
                "status",
                "reason",
                "value",
                "error",
                "interrupted_error",
                "value_export_error",
            ],
            RecordKind::Summary => &[
                "type",
                "message",
                "message_truncated",
                "representation",
                "chain",
                "chain_truncated",
            ],
            RecordKind::ChainLink => &["relation", "type", "message", "message_truncated"],
        };
        let mut seen = HashSet::new();
        for (key, value) in pairs {
            let Some(MontyNode::String(key)) = graph.nodes().get(key.index()) else {
                panic!("text key required");
            };
            assert!(
                keys.contains(&key.as_str()) && seen.insert(key.as_str()),
                "unknown or duplicate key"
            );
            assert!(graph.nodes().get(value.index()).is_some(), "value reference");
        }
        match kind {
            RecordKind::Summary => {
                for required in ["type", "message", "message_truncated", "representation"] {
                    assert!(seen.contains(required), "missing key");
                }
                assert_eq!(
                    seen.contains("chain"),
                    seen.contains("chain_truncated"),
                    "chain and chain_truncated must appear together"
                );
            }
            RecordKind::Outcome | RecordKind::ChainLink => {
                assert_eq!(seen.len(), keys.len(), "missing key");
            }
        }
        let mut output = serde_json::Map::new();
        for (key, value) in pairs {
            let MontyNode::String(key) = graph.node(*key) else {
                unreachable!()
            };
            let node = graph.node(*value);
            let decoded = match (kind, key.as_str()) {
                (RecordKind::Outcome, "interrupted_error") if !matches!(node, MontyNode::None) => {
                    record(graph, *value, RecordKind::Summary)
                }
                (RecordKind::Summary, "chain") => {
                    let MontyNode::List(items) = node else {
                        panic!("chain list required");
                    };
                    assert!(items.len() <= 4, "chain exceeds bound");
                    Value::Array(
                        items
                            .iter()
                            .map(|item| record(graph, *item, RecordKind::ChainLink))
                            .collect(),
                    )
                }
                (RecordKind::Summary, "chain_truncated")
                | (RecordKind::Summary | RecordKind::ChainLink, "message_truncated") => {
                    let MontyNode::Bool(b) = node else {
                        panic!("boolean required");
                    };
                    Value::Bool(*b)
                }
                (RecordKind::ChainLink, "relation") => {
                    let MontyNode::String(text) = node else {
                        panic!("relation string required");
                    };
                    assert!(matches!(text.as_str(), "cause" | "context"), "invalid chain relation");
                    Value::String(text.clone())
                }
                (RecordKind::Summary, "representation") => {
                    let MontyNode::String(text) = node else {
                        panic!("representation string required");
                    };
                    assert_eq!(text, "metadata-only", "invalid representation");
                    Value::String(text.clone())
                }
                _ => match node {
                    MontyNode::String(text) => Value::String(text.clone()),
                    MontyNode::None
                        if matches!(
                            (kind, key.as_str()),
                            (
                                RecordKind::Outcome,
                                "value" | "error" | "interrupted_error" | "value_export_error"
                            ) | (RecordKind::Summary | RecordKind::ChainLink, "message")
                        ) =>
                    {
                        Value::Null
                    }
                    _ => panic!("text or explicit nullable field required"),
                },
            };
            output.insert(key.clone(), decoded);
        }
        if matches!(kind, RecordKind::Summary)
            && let (Some(Value::Array(chain)), Some(Value::Bool(truncated))) =
                (output.get("chain"), output.get("chain_truncated"))
        {
            assert!(
                !chain.is_empty() || *truncated,
                "unchained summary must omit chain and chain_truncated"
            );
        }
        Value::Object(output)
    }
    let (graph, root) = graph_parts(value);
    MontyGraph::validate(graph.nodes()).expect("valid graph references");
    record(graph, root, RecordKind::Outcome)
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let step = args[1].ends_with("-step");
    let mode = args[1].trim_end_matches("-step");
    if mode == "start-idle" {
        let mut repl = MontyRepl::new(
            "concurrent_io.py",
            ResourceTracker::default(),
            CompileOptions::default(),
        );
        repl.feed_run(&fs::read_to_string(&args[2]).unwrap(), vec![], PrintWriter::Disabled)
            .unwrap();
        fs::write(
            &args[3],
            dump("concurrent_io.py", None, &[], SessionRef::Idle(&repl)).unwrap(),
        )
        .unwrap();
        println!("{{\"idle\":true}}");
        return;
    }
    if mode == "inspect" {
        let state = Dump::load(&fs::read(&args[2]).unwrap()).unwrap().state;
        let view = match &state {
            Session::Idle(repl) => serde_json::to_value(SessionRef::Idle(repl)).unwrap(),
            Session::Suspended(progress) => serde_json::to_value(SessionRef::Suspended(progress)).unwrap(),
            Session::Running(_) => panic!("REPL snapshot required"),
        };
        println!("{view}");
        if let Session::Suspended(progress) = state {
            drop(progress.into_repl());
        }
        return;
    }
    let progress = if mode == "start" || mode == "run" {
        start(&args[2])
    } else if mode == "feed-idle" {
        let Session::Idle(repl) = Dump::load(&fs::read(&args[2]).unwrap()).unwrap().state else {
            panic!("idle")
        };
        repl.feed_start(&fs::read_to_string(&args[3]).unwrap(), vec![], PrintWriter::Disabled)
            .unwrap()
    } else {
        let state = Dump::load(&fs::read(&args[2]).unwrap()).unwrap().state;
        if mode == "dispose" && matches!(state, Session::Idle(_)) {
            println!("{{\"disposed\":true}}");
            return;
        }
        let Session::Suspended(progress) = state else {
            panic!("suspended")
        };
        if mode == "dispose" {
            drop(progress.into_repl());
            println!("{{\"disposed\":true}}");
            return;
        }
        if mode == "reject" {
            let ReplProgress::ResolveFutures(pending) = progress.as_ref() else {
                panic!("pending")
            };
            let batch: Value = serde_json::from_str(&args[3]).unwrap();
            let results: Result<Vec<_>, _> = batch
                .as_array()
                .unwrap()
                .iter()
                .map(|reply| {
                    let id = reply["id"]
                        .as_u64()
                        .and_then(|id| u32::try_from(id).ok())
                        .ok_or_else(|| MontyException::runtime_error("invalid call_id: expected u32"))?;
                    Ok((
                        id,
                        ExtFunctionResult::Return(MontyObject::string(reply["value"].as_str().unwrap())),
                    ))
                })
                .collect();
            let error = results
                .and_then(|results| pending.validate_results(&results))
                .expect_err("invalid batch rejected by Rust");
            fs::write(
                args.last().unwrap(),
                dump("concurrent_io.py", None, &[], SessionRef::Suspended(&progress)).unwrap(),
            )
            .unwrap();
            println!("{}", json!({"rejected":error.to_string()}));
            drop(progress.into_repl());
            return;
        }
        resume(*progress, &serde_json::from_str(&args[3]).unwrap())
    };
    let (mut progress, mut view) = boundary(progress, step);
    if mode == "feed-idle" {
        assert!(
            matches!(progress, ReplProgress::Complete { .. }),
            "idle continuation must complete"
        );
    }
    if mode == "run" {
        let batches: Vec<Value> = serde_json::from_str(&fs::read_to_string(&args[3]).unwrap()).unwrap();
        let mut views = vec![view];
        for batch in batches {
            (progress, view) = boundary(resume(progress, &batch), step);
            views.push(view);
        }
        assert!(matches!(progress, ReplProgress::Complete { .. }));
        println!("{}", json!(views));
    } else {
        if matches!(
            progress,
            ReplProgress::ResolveFutures(_) | ReplProgress::FunctionCall(_) | ReplProgress::OsCall(_)
        ) {
            fs::write(
                args.last().unwrap(),
                dump("concurrent_io.py", None, &[], SessionRef::Suspended(&progress)).unwrap(),
            )
            .unwrap();
        }
        println!("{view}");
    }
    drop(progress.into_repl());
}
