//! Uploading against a local server that answers like the v3 API and S3.
//! Nothing here can reach Nexus Mods: the client is pointed at the server
//! before anything is sent.

use std::io::{Read as _, Write as _};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::Mutex;
use serde_json::{Value, json};

use super::*;
use crate::conflicts::{Conflict, Conflicts, SharedFile};
use crate::download_queue::tests::{GAME, engine_in, wait_for};
use crate::nexus::UserInfo;
use crate::state::NexusRef;

#[derive(Debug, Clone)]
struct Request {
    line: String,
    head: String,
    body: Vec<u8>,
}

impl Request {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap()
    }
}

type Answer = (u16, Vec<(&'static str, String)>, String);

struct Site {
    base: String,
    asked: Arc<Mutex<Vec<Request>>>,
}

impl Site {
    /// `answer` gets the server's address, the request and may override what
    /// the site normally says.
    fn start(part_size: u64, answer: impl Fn(&Request) -> Option<Answer> + Send + 'static) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let asked = Arc::new(Mutex::new(Vec::new()));
        let (log, own) = (asked.clone(), base.clone());
        std::thread::spawn(move || {
            for sock in listener.incoming() {
                let Ok(mut sock) = sock else { continue };
                let mut data = Vec::new();
                let mut buf = [0u8; 65536];
                let split = loop {
                    if let Some(at) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at;
                    }
                    match sock.read(&mut buf) {
                        Ok(0) | Err(_) => break 0,
                        Ok(n) => data.extend_from_slice(&buf[..n]),
                    }
                };
                if split == 0 {
                    continue;
                }
                let head = String::from_utf8_lossy(&data[..split]).to_string();
                let length = head
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length: ").and_then(|n| n.trim().parse::<usize>().ok()))
                    .unwrap_or(0);
                while data.len() < split + 4 + length {
                    match sock.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => data.extend_from_slice(&buf[..n]),
                    }
                }
                let line = head.lines().next().unwrap().trim_end_matches(" HTTP/1.1").to_string();
                let request = Request { line, head, body: data[split + 4..].to_vec() };
                let (status, headers, body) = answer(&request).unwrap_or_else(|| usual(&own, part_size, &request));
                log.lock().push(request);
                let headers: String = headers.into_iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let _ = write!(sock, "HTTP/1.1 {status} X\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        Self { base, asked }
    }

    fn lines(&self) -> Vec<String> {
        self.asked.lock().iter().map(|r| r.line.clone()).collect()
    }

    fn get(&self, line: &str) -> Request {
        self.asked.lock().iter().rev().find(|r| r.line == line).cloned().unwrap_or_else(|| panic!("no {line}: {:?}", self.lines()))
    }
}

/// What the site answers when all is well.
fn usual(base: &str, part_size: u64, r: &Request) -> Answer {
    let data = |v: Value| (200, vec![("Content-Type", "application/json".into())], json!({ "data": v }).to_string());
    match r.line.as_str() {
        "POST /v3/uploads/multipart" => {
            let parts = r.json()["size_bytes"].as_u64().unwrap().div_ceil(part_size);
            let urls: Vec<String> = (1..=parts).map(|n| format!("{base}/s3/part?n={n}&signature=secret")).collect();
            data(json!({ "id": "up-1", "part_size_bytes": part_size, "part_presigned_urls": urls, "complete_presigned_url": format!("{base}/s3/complete") }))
        }
        l if l.starts_with("PUT /s3/part") => (200, vec![("ETag", format!("\"{}\"", r.body.len()))], String::new()),
        "POST /s3/complete" => (200, vec![], "<CompleteMultipartUploadResult/>".into()),
        "POST /v3/uploads/up-1/finalise" | "GET /v3/uploads/up-1" => data(json!({ "id": "up-1", "state": "available" })),
        "POST /v3/collections" => {
            data(json!({ "id": "77", "slug": "abc123", "revision_id": "701", "revision_number": 1, "revision_status": "draft" }))
        }
        "PATCH /v3/collections/77" => (204, vec![], String::new()),
        "POST /v3/collections/77/revisions" => data(json!({ "id": "702", "revision_number": 2, "revision_status": "draft" })),
        _ => (404, vec![], r#"{"title":"Not found"}"#.into()),
    }
}

/// An engine with a collection of one Nexus mod and one bundled mod.
fn curator(site: &Site) -> (tempfile::TempDir, Arc<Engine>, String) {
    let tmp = tempfile::tempdir().unwrap();
    let e = engine_in(tmp.path(), "data");
    e.nexus.set_api_key(Some("test-key".into()));
    e.nexus.use_test_api(&site.base);
    e.mutate(|s| {
        s.user = Some(UserInfo { user_id: 1, name: "tester".into(), is_premium: false, is_supporter: false, profile_url: None });
    });
    for id in ["Nexus Mod", "Own Mod"] {
        super::tests::write(&e.paths.staging(GAME).join(id).join(format!("archive/pc/mod/{id}.archive")), id.as_bytes());
    }
    let id = e.create_empty_collection("Shared Setup").unwrap();
    e.mutate_persisted(|s| {
        let mut m = ModEntry::new_for_test("Nexus Mod");
        m.nexus = Some(NexusRef { domain: GAME.into(), mod_id: 5, file_id: 6 });
        m.version = Some("1.2".into());
        m.archive_md5 = Some("00ff".into());
        m.author = Some("someone".into());
        s.game_state.mods.insert(m.id.clone(), m);
        let own = ModEntry::new_for_test("Own Mod");
        s.game_state.mods.insert(own.id.clone(), own);
    });
    e.add_to_collection(&id, &["Nexus Mod".into(), "Own Mod".into()]).unwrap();
    e.edit_collection(&id, |c| {
        c.summary = "What it is".into();
        c.instructions = "How to install".into();
        c.members[0].instructions = "note".into();
        c.members[1].source = SourceType::Bundle;
    })
    .unwrap();
    (tmp, e, id)
}

#[test]
fn a_new_collection_is_uploaded_and_then_updated() {
    let site = Site::start(100, |_| None);
    let (tmp, e, id) = curator(&site);
    let up = e.block_on(e.upload_now(&id)).unwrap();
    assert_eq!((up.collection_id.as_str(), up.slug.as_str(), up.revision, up.status.as_str()), ("77", "abc123", 1, "draft"));

    // The archive went up in parts, to addresses that never see the key.
    let session = site.get("POST /v3/uploads/multipart");
    assert!(session.head.to_ascii_lowercase().contains("apikey: test-key"));
    assert_eq!(session.json()["filename"], "collection_0.7z");
    let parts: Vec<Request> = site.asked.lock().iter().filter(|r| r.line.starts_with("PUT")).cloned().collect();
    assert!(parts.len() > 1);
    let archive: Vec<u8> = parts.iter().flat_map(|p| p.body.clone()).collect();
    assert_eq!(archive.len() as u64, session.json()["size_bytes"].as_u64().unwrap());
    let finish = site.get("POST /s3/complete");
    for r in parts.iter().chain([&finish]) {
        let head = r.head.to_ascii_lowercase();
        assert!(!head.contains("apikey") && !head.contains("application-name"), "{head}");
    }
    let head = parts[0].head.to_ascii_lowercase();
    assert!(head.contains("content-type: application/octet-stream") && head.contains("content-length: 100"), "{head}");
    assert!(head.contains("content-disposition: attachment; filename=\"collection_0.7z\""), "{head}");
    let xml = String::from_utf8(finish.body).unwrap();
    assert!(xml.starts_with("<CompleteMultipartUpload>\n  <Part>\n    <PartNumber>1</PartNumber>\n    <ETag>\"100\"</ETag>\n  </Part>"), "{xml}");

    // It is the exported collection, with its instructions and bundled mod.
    let file = tmp.path().join("sent.7z");
    std::fs::write(&file, archive).unwrap();
    crate::archive::extract(&file, &tmp.path().join("sent")).unwrap();
    let c: Value = serde_json::from_slice(&std::fs::read(tmp.path().join("sent/collection.json")).unwrap()).unwrap();
    assert_eq!(c["info"]["installInstructions"], "How to install");
    assert_eq!(c["info"]["author"], "tester");
    let bundled = c["mods"][1]["source"]["fileExpression"].as_str().unwrap();
    assert!(tmp.path().join("sent/bundled").join(bundled).join("archive/pc/mod/Own Mod.archive").is_file());

    // The request itself has the short form of the manifest.
    let sent = site.get("POST /v3/collections").json();
    assert_eq!(sent["upload_id"], "up-1");
    let data = &sent["collection_data"];
    assert_eq!((&data["adult_content"], &data["collection_schema_id"]), (&json!(false), &json!(1)));
    let manifest = &data["collection_manifest"];
    assert_eq!(
        manifest["info"],
        json!({
            "author": "tester", "author_url": null, "name": "Shared Setup", "description": "What it is", "summary": null,
            "domain_name": GAME, "game_versions": c["info"]["gameVersions"]
        })
    );
    assert_eq!(
        manifest["mods"][0],
        json!({
            "name": "Nexus Mod", "version": "1.2", "optional": false, "domain_name": GAME, "author": "someone",
            "source": {
                "type": "nexus", "mod_id": "5", "file_id": "6", "md5": "00ff", "file_size": null, "update_policy": "exact",
                "logical_filename": "Nexus Mod", "file_expression": null, "url": null, "adult_content": null
            }
        })
    );
    assert_eq!(manifest["mods"][1]["source"]["type"], "bundle");
    assert!(manifest["mods"][1]["source"].get("mod_id").is_none());

    // The next upload is a revision of it.
    let c = e.snapshot().workshop.collections[&id].clone();
    assert_eq!((c.uploaded.as_ref(), c.version()), (Some(&up), 2));
    e.edit_collection(&id, |c| c.name = "Better Name".into()).unwrap();
    let up = e.block_on(e.upload_now(&id)).unwrap();
    assert_eq!((up.collection_id.as_str(), up.slug.as_str(), up.revision), ("77", "abc123", 2));
    assert_eq!(site.get("PATCH /v3/collections/77").json(), json!({ "name": "Better Name" }));
    assert_eq!(site.get("POST /v3/uploads/multipart").json()["filename"], "collection_2.7z");
    assert_eq!(site.lines().iter().filter(|l| *l == "POST /v3/collections").count(), 1);

    // Another account can't add revisions to it: a collection of its own.
    e.mutate(|s| s.user.as_mut().unwrap().user_id = 2);
    e.block_on(e.upload_now(&id)).unwrap();
    assert_eq!(site.lines().iter().filter(|l| *l == "POST /v3/collections").count(), 2);
    assert!(e.snapshot().workshop.job.is_none());
}

#[test]
fn a_rejected_collection_says_why_and_stays_unsent() {
    let site = Site::start(1 << 20, |r| {
        let problem = r#"{"type":"x","title":"Invalid","status":422,"detail":"Validation failed","errors":[{"pointer":"/collection_data/name","detail":"is taken"}]}"#;
        (r.line == "POST /v3/collections").then(|| (422, vec![], problem.into()))
    });
    let (_tmp, e, id) = curator(&site);
    let err = e.block_on(e.upload_now(&id)).unwrap_err();
    let v3 = err.downcast_ref::<crate::nexus::v3::V3Error>().unwrap();
    assert_eq!((v3.status, v3.to_string().as_str(), v3.text().as_str()), (422, "Validation failed", "/collection_data/name: is taken"));
    assert_eq!(e.snapshot().workshop.collections[&id].uploaded, None);
}

#[test]
fn a_part_is_sent_again_when_the_storage_is_busy() {
    let failures = AtomicU32::new(2);
    let site = Site::start(200, move |r| {
        let fail = r.line.contains("n=2&") && failures.load(Ordering::SeqCst) > 0;
        failures.fetch_sub(u32::from(fail), Ordering::SeqCst);
        fail.then(|| (503, vec![], "SlowDown".into()))
    });
    let (_tmp, e, id) = curator(&site);
    e.block_on(e.upload_now(&id)).unwrap();
    let second: Vec<Vec<u8>> = site.asked.lock().iter().filter(|r| r.line.contains("n=2&")).map(|r| r.body.clone()).collect();
    assert_eq!(second.len(), 3);
    assert!(second.iter().all(|b| *b == second[0]));
}

#[test]
fn a_storage_failure_ends_the_upload() {
    type Bad = fn(&Request) -> Option<Answer>;
    let cases: [(Bad, &str); 3] = [
        (|r| (r.line == "POST /s3/complete").then(|| (200, vec![], "<Error><Code>InternalError</Code></Error>".into())), "InternalError"),
        (|r| r.line.starts_with("PUT").then(|| (200, vec![], String::new())), "ETag"),
        (|r| r.line.starts_with("PUT").then(|| (403, vec![], "no".into())), "HTTP 403"),
    ];
    for (bad, says) in cases {
        let site = Site::start(1 << 20, bad);
        let (_tmp, e, id) = curator(&site);
        let err = format!("{:#}", e.block_on(e.upload_now(&id)).unwrap_err());
        assert!(err.contains(says), "{err}");
        assert!(!err.contains("signature"), "signed addresses stay out of messages: {err}");
        assert!(!site.lines().contains(&"POST /v3/collections".to_string()));
    }
    // More or fewer addresses than parts.
    let site = Site::start(1 << 20, |r| {
        let session = json!({ "data": { "id": "up-1", "part_size_bytes": 10, "part_presigned_urls": ["http://127.0.0.1:1/x"], "complete_presigned_url": "http://127.0.0.1:1/y" } });
        (r.line == "POST /v3/uploads/multipart").then(|| (200, vec![], session.to_string()))
    });
    let (_tmp, e, id) = curator(&site);
    let err = format!("{:#}", e.block_on(e.upload_now(&id)).unwrap_err());
    assert!(err.contains("Multipart layout mismatch"), "{err}");
}

#[test]
fn an_upload_can_be_cancelled() {
    let engine: Arc<Mutex<Option<Arc<Engine>>>> = Arc::default();
    let seen = engine.clone();
    let site = Site::start(200, move |r| {
        if r.line.contains("n=1&") {
            seen.lock().as_ref().unwrap().cancel_workshop_job();
        }
        None
    });
    let (_tmp, e, id) = curator(&site);
    *engine.lock() = Some(e.clone());
    let err = e.block_on(e.upload_now(&id)).unwrap_err();
    assert!(err.chain().any(|c| c.is::<crate::install::Cancelled>()), "{err:#}");
    assert!(!site.lines().iter().any(|l| l.contains("n=2&") || l.contains("finalise")), "{:?}", site.lines());
    assert!(e.snapshot().workshop.job.is_none());
    *engine.lock() = None;
}

/// A tool's settings can hold an access token or the user's name (in a
/// path): the question names all that goes along, but not the values.
#[test]
fn the_question_names_what_a_tool_gives_away() {
    let site = Site::start(1 << 20, |_| None);
    let (tmp, e, id) = curator(&site);
    let exe = tmp.path().join("my tools").join("xEdit.exe");
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    std::fs::write(&exe, b"x").unwrap();
    let entry = |name: &str| crate::tools::ToolEntry {
        name: Some(name.into()),
        path: Some(exe.clone()),
        parameters: Some(vec!["-quick".into()]),
        working_directory: Some(tmp.path().to_path_buf()),
        environment: [("SITE_TOKEN".to_string(), "very-secret".to_string())].into(),
        custom: true,
        ..Default::default()
    };
    let game = e.game().unwrap().id().to_string();
    e.update_settings(|s| {
        let tools = s.tools.entry(game).or_default();
        tools.insert("picked".into(), entry("My xEdit"));
        tools.insert("other".into(), entry("Other Tool"));
    })
    .unwrap();
    // One that was removed since isn't sent, so it isn't named either.
    e.edit_collection(&id, |c| c.included_tools = ["picked", "removed"].map(String::from).into()).unwrap();

    e.upload_collection(&id);
    wait_for("the question", || e.snapshot().question.is_some());
    let q = e.snapshot().question.clone().unwrap();
    let lines: Vec<&String> = q.message.iter().filter(|l| l.contains("tool")).collect();
    let [line] = lines[..] else { panic!("one line for one tool: {:#?}", q.message) };
    let folder = tmp.path().to_string_lossy();
    for part in ["My xEdit", &*exe.to_string_lossy(), "-quick", &format!("folder {folder}"), "SITE_TOKEN", "with their values"] {
        assert!(line.contains(part), "{part} in {line}");
    }
    assert!(!q.message.join("\n").contains("very-secret"));
    e.answer_question(q.id, "Cancel");
    wait_for("the question to go", || e.snapshot().question.is_none());
}

/// Nothing is sent before "Upload" is clicked in a question that says what
/// goes where.
#[test]
fn an_upload_asks_first() {
    let site = Site::start(1 << 20, |_| None);
    let (_tmp, e, id) = curator(&site);
    let question = |title: &str| {
        wait_for(title, || e.snapshot().question.as_ref().is_some_and(|q| q.title == title));
        e.snapshot().question.clone().unwrap()
    };
    let gone = || wait_for("the question to go", || e.snapshot().question.is_none());

    e.upload_collection(&id);
    let q = question("Share on Nexus Mods");
    assert!(q.text.contains("\"Shared Setup\"") && q.text.contains("draft"), "{}", q.text);
    let lines = q.message.join("\n");
    assert!(lines.contains("a new collection on nexusmods.com, as tester"), "{lines}");
    assert!(lines.contains("its 2 mods") && lines.contains("bundled mods: Own Mod"), "{lines}");
    e.answer_question(q.id, "Cancel");
    gone();
    std::thread::sleep(std::time::Duration::from_millis(100));
    assert_eq!(site.lines(), Vec::<String>::new());

    // Conflicts have to be solved first.
    let with = |other: &str| vec![Conflict { other: other.into(), files: vec![0], suggestion: None }];
    let conflicts = Conflicts {
        files: vec![SharedFile { path: "x.archive".into(), providers: vec![] }],
        by_mod: [("Nexus Mod".to_string(), with("Own Mod")), ("Own Mod".to_string(), with("Nexus Mod"))].into(),
    };
    e.mutate(|s| s.conflicts = Some(Arc::new(conflicts)));
    e.upload_collection(&id);
    let q = question("Resolve conflicts before uploading");
    e.answer_question(q.id, "Close");
    gone();
    e.mutate(|s| s.conflicts = None);

    e.upload_collection(&id);
    let q = question("Share on Nexus Mods");
    e.answer_question(q.id, "Upload");
    wait_for("the note", || e.snapshot().notifications.iter().any(|n| n.text.contains("Collection submitted")));
    assert!(site.lines().contains(&"POST /v3/collections".to_string()));

    // Mods that are gone, and being logged out.
    e.mutate_persisted(|s| s.game_state.mods.remove("Own Mod"));
    e.upload_collection(&id);
    let q = question("Collection isn't fully installed");
    assert_eq!(q.message, ["Own Mod"]);
    e.answer_question(q.id, "Close");
    gone();
    e.mutate(|s| s.user = None);
    let err = e.block_on(e.confirm_upload(&id)).unwrap_err();
    assert!(err.to_string().contains("logged into nexusmods.com"), "{err}");
}
