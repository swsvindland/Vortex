//! Uploading a workshop collection to Nexus Mods as a draft
//! (`collections/util/uploadCollection.ts`, `collectionExport.ts`
//! `doExportToAPI`, `nexus_integration/util_v3/manifestMapping.ts`).
//!
//! The one way in from outside is [`Engine::upload_collection`], which asks
//! first and says what is sent and where.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use serde_json::{Value, json};

use super::export::picked_tools;
use super::{Stored, Uploaded, WorkshopCollection, file, versioned_name};
use crate::collections::types::SourceType;
use crate::engine::{Engine, Level, NoteAction, NoteCommand};
use crate::nexus::v3::V3Error;
use crate::question::Question;
use crate::state::ModEntry;
use crate::tools::ToolView;

/// Upstream `TOS_URL`.
pub const GUIDELINES_URL: &str = "https://help.nexusmods.com/article/115-guidelines-for-collections";

/// Upstream `filterInfo` and `toV3CollectionPayload`: what goes into the
/// request next to the archive.
pub(crate) fn payload(manifest: &Value) -> Value {
    // An empty text is no text (`|| null`).
    let text = |v: &Value| v.as_str().filter(|t| !t.is_empty()).map_or(Value::Null, Value::from);
    let id = |v: &Value| v.as_u64().map(|n| n.to_string());
    let info = &manifest["info"];
    let mods: Vec<Value> = manifest["mods"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            let s = &m["source"];
            let mut source = json!({
                "type": s["type"],
                "md5": s["md5"],
                // Upstream leaves the size out of what it maps (`filterInfoModSource`).
                "file_size": null,
                "update_policy": s["updatePolicy"],
                "logical_filename": s["logicalFilename"],
                "file_expression": s["fileExpression"],
                "url": s["url"],
                "adult_content": s["adultContent"],
            });
            for (key, from) in [("mod_id", "modId"), ("file_id", "fileId")] {
                if let Some(id) = id(&s[from]) {
                    source[key] = id.into();
                }
            }
            json!({
                "name": m["name"],
                "version": m["version"],
                "optional": m["optional"],
                "domain_name": m["domainName"],
                "source": source,
                "author": m["author"],
            })
        })
        .collect();
    json!({
        "adult_content": false,
        "collection_schema_id": 1,
        "collection_manifest": {
            "info": {
                "author": info["author"],
                "author_url": text(&info["authorUrl"]),
                "name": info["name"],
                "description": text(&info["description"]),
                "summary": text(&info["summary"]),
                "domain_name": info["domainName"],
                "game_versions": info["gameVersions"],
            },
            "mods": mods,
        },
    })
}

/// What goes along of a tool. Folders and environment variables can give away
/// a user name or an access token, so they are named; the values aren't shown.
fn tool_line(tool: &ToolView, exe: &Path) -> String {
    let mut line = format!("Sent: your tool \"{}\": {}", tool.name, exe.display());
    for parameter in &tool.parameters {
        line.push(' ');
        line.push_str(parameter);
    }
    if let Some(folder) = &tool.working_directory {
        line.push_str(&format!(", started in the folder {}", folder.display()));
    }
    if !tool.environment.is_empty() {
        let names: Vec<&str> = tool.environment.keys().map(String::as_str).collect();
        line.push_str(&format!(", its environment variables with their values: {}", names.join(", ")));
    }
    line
}

/// "Share on Nexus Mods": what is sent, where to and as whom.
fn confirmation(c: &WorkshopCollection, own: Option<&Uploaded>, user: &str, mods: &BTreeMap<String, ModEntry>, tools: Vec<String>) -> Question {
    let names = |wanted: &dyn Fn(&super::Member) -> bool| -> Vec<String> {
        c.members.iter().filter(|m| wanted(m)).map(|m| m.find(mods).map_or_else(|| m.name.clone(), versioned_name)).collect()
    };
    let mut lines = vec![
        match own {
            None => format!("Where: a new collection on nexusmods.com, as {user}"),
            Some(u) => format!("Where: a new revision of nexusmods.com/collections/{} (now at revision {}), as {user}", u.slug, u.revision),
        },
        "Sent: the collection's name, description and instructions".to_string(),
        format!("Sent: the list of its {} mods with their versions, sources, rules and installer options", c.members.len()),
    ];
    let bundled = names(&|m| m.source == SourceType::Bundle);
    if !bundled.is_empty() {
        lines.push(format!("Sent: all files of the bundled mods: {}", bundled.join(", ")));
    }
    let edited = names(&|m| m.save_edits);
    if !edited.is_empty() {
        lines.push(format!("Sent: your changes to the files of: {}", edited.join(", ")));
    }
    lines.extend(tools);
    let text = format!(
        "You are about to upload \"{}\" to Nexus Mods in a draft state. You will be able to add additional metadata and media before sharing it with the community.",
        c.name
    );
    Question::new("Share on Nexus Mods", text, &["Cancel", "Upload"])
        .message(lines)
        .after(format!("Please ensure that your collection complies with our Collections Guidelines before publishing: {GUIDELINES_URL}"))
}

impl Engine {
    /// "Upload New"/"Upload Update": check, ask, then upload. Nothing leaves
    /// this PC before the user clicked "Upload" in the question.
    pub fn upload_collection(self: &Arc<Self>, id: &str) {
        let (this, id) = (self.clone(), id.to_string());
        self.spawn(async move {
            if !this.confirm_upload(&id).await? {
                return Ok(());
            }
            match this.upload_now(&id).await {
                Ok(up) => {
                    let domain = this.game().map(|g| g.nexus_domain()).unwrap_or_default();
                    let url = format!("https://www.nexusmods.com/games/{domain}/collections/{}/revisions/{}", up.slug, up.revision);
                    let open = NoteAction { label: "Open in Browser".into(), command: NoteCommand::OpenUrl(url) };
                    this.notify_with(Level::Success, "Collection submitted", vec![open]);
                    Ok(())
                }
                Err(e) if e.is::<V3Error>() => {
                    let reasons = e.downcast_ref::<V3Error>().map(V3Error::text).unwrap_or_default();
                    this.notify(Level::Error, format!("The server rejected this collection\n{reasons}"));
                    Ok(())
                }
                Err(e) => Err(e.context("Failed to upload collection")),
            }
        });
    }

    /// The checks before an upload and its question. `false` when it must not
    /// go ahead.
    pub(super) async fn confirm_upload(self: &Arc<Self>, id: &str) -> Result<bool> {
        let question = self.upload_question(id)?;
        Ok(self.ask(question).await.is("Upload"))
    }

    /// What to ask before an upload, or what stands in its way.
    fn upload_question(&self, id: &str) -> Result<Question> {
        let s = self.snapshot();
        let c = s.workshop.collections.get(id).ok_or_else(|| anyhow!("unknown collection {id}"))?;
        let user = s.user.as_ref().ok_or_else(|| anyhow!("You have to be logged into nexusmods.com to upload collections."))?;
        if c.members.is_empty() {
            bail!("Can't upload an empty collection");
        }
        let mods = &s.game_state.mods;
        if s.conflicts.as_ref().is_some_and(|k| k.unresolved_pairs(mods) > 0) {
            let text = "You have unresolved mod conflicts in your current mods setup. Please resolve them before uploading a collection.";
            return Ok(Question::new("Resolve conflicts before uploading", text, &["Close"]));
        }
        let missing: Vec<String> = c.members.iter().filter(|m| m.find(mods).is_none()).map(|m| m.name.clone()).collect();
        if !missing.is_empty() {
            let text = "You can only upload collections that are fully installed on this system.\nIf you have removed mods that were part of this collection you may want to remove them from the collection as well. If this collection is connected to a profile you can simply update from that.";
            return Ok(Question::new("Collection isn't fully installed", text, &["Close"]).message(missing));
        }
        let own = c.uploaded.as_ref().filter(|u| u.uploader_id == Some(user.user_id));
        let game = self.game().ok_or_else(|| anyhow!("no game selected"))?;
        let entries = s.settings.tools.get(game.id()).cloned().unwrap_or_default();
        let (all, game_dir) = (crate::tools::list(game.as_ref(), &entries, None), self.game_dir());
        let tools = picked_tools(&all, c, game_dir.as_deref()).map(|(t, exe)| tool_line(t, exe)).collect();
        Ok(confirmation(c, own, &user.name, mods, tools))
    }

    /// Build, transfer and submit (upstream `doExportToAPI`).
    pub(super) async fn upload_now(self: &Arc<Self>, id: &str) -> Result<Uploaded> {
        let (game, c, user) = {
            let s = self.snapshot();
            let game = s.game.as_ref().map(|g| g.id.clone()).ok_or_else(|| anyhow!("no game selected"))?;
            let c = s.workshop.collections.get(id).cloned().ok_or_else(|| anyhow!("unknown collection {id}"))?;
            (game, c, s.user.clone().ok_or(crate::nexus::NexusError::NotLoggedIn)?)
        };
        let (_job, stop) = self.start_workshop_job(id)?;
        let packed = self.pack_collection(id, &stop, false).await?;
        // Someone else's collection can't get a revision: this makes an own one.
        let own = c.uploaded.as_ref().filter(|u| u.uploader_id == Some(user.user_id));

        let archive = packed.archive();
        let total = std::fs::metadata(&archive)?.len();
        self.update_workshop_job(|j| {
            j.title = "Uploading Collection";
            j.message.clear();
            j.progress = (0, total);
        });
        self.mutate(|s| s.activity = Some("Uploading Collection".into()));
        let sent = Arc::new(AtomicU64::new(0));
        let file_name = format!("collection_{}.7z", c.version());
        let upload = {
            let transfer = self.nexus.upload_file(&archive, &file_name, &sent, &stop);
            tokio::pin!(transfer);
            loop {
                tokio::select! {
                    done = &mut transfer => break done?,
                    () = tokio::time::sleep(Duration::from_millis(200)) => {
                        self.update_workshop_job(|j| j.progress = (sent.load(Ordering::Relaxed), total));
                    }
                }
            }
        };
        if stop.load(Ordering::Acquire) {
            bail!(crate::install::Cancelled);
        }
        let made = self.nexus.submit_collection(own.map(|u| u.collection_id.as_str()), &c.name, &upload, &payload(&packed.manifest)).await?;
        let uploaded = Uploaded {
            collection_id: made.collection_id,
            slug: made.slug.or_else(|| own.map(|u| u.slug.clone())).unwrap_or_default(),
            revision_id: made.revision_id,
            revision: made.revision,
            status: made.status,
            uploader_id: Some(user.user_id),
            at: Some(Utc::now()),
        };
        self.store_upload(&game, id, &uploaded)?;
        Ok(uploaded)
    }

    /// Remember what the collection became, even when the user went to
    /// another game meanwhile.
    fn store_upload(&self, game: &str, id: &str, uploaded: &Uploaded) -> Result<()> {
        if self.snapshot().game.as_ref().is_some_and(|g| g.id == game) {
            return self.edit_collection(id, |c| c.uploaded = Some(uploaded.clone()));
        }
        let path = file(&self.paths, game);
        let mut stored: Stored = crate::fsops::read_json(&path)?.unwrap_or_default();
        if let Some(c) = stored.collections.get_mut(id) {
            c.uploaded = Some(uploaded.clone());
        }
        crate::fsops::write_json_atomic(&path, &stored)
    }
}
