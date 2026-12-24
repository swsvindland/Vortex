//! Nexus Mods calls behind the Mods page: the game's categories, endorsing
//! and tracking mods (`@nexusmods/nexus-api` `getGameInfo`, `endorseMod`,
//! `getEndorsements`, `getTrackedMods`, `trackMod`, `untrackMod`) and mod
//! details for many mods at once (GraphQL `legacyMods`).

use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

use super::{NexusClient, NexusError};

/// `GET /v1/games/{domain}`: the game's numeric id and its mod categories.
#[derive(Debug, Clone, Deserialize)]
pub struct NexusGame {
    pub id: u64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub categories: Vec<crate::categories::NexusCategory>,
}

/// One entry of `GET /v1/user/endorsements`.
#[derive(Debug, Clone, Deserialize)]
pub struct Endorsement {
    pub mod_id: u64,
    pub domain_name: String,
    #[serde(default)]
    pub status: String,
}

/// One entry of `GET /v1/user/tracked_mods`.
#[derive(Debug, Clone, Deserialize)]
pub struct TrackedMod {
    pub mod_id: u64,
    pub domain_name: String,
}

fn lenient_u64<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<u64, D::Error> {
    match Value::deserialize(d)? {
        Value::Number(n) => n.as_u64().ok_or_else(|| serde::de::Error::custom("not an id")),
        Value::String(s) => s.trim().parse().map_err(serde::de::Error::custom),
        _ => Err(serde::de::Error::custom("not an id")),
    }
}

pub(super) fn id_string<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<String, D::Error> {
    Ok(match Value::deserialize(d)? {
        Value::String(s) => s,
        Value::Null => String::new(),
        other => other.to_string(),
    })
}

/// A mod as GraphQL `legacyMods` returns it (the fields asked for in [`MODS_QUERY`]).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModDetails {
    #[serde(deserialize_with = "lenient_u64")]
    pub mod_id: u64,
    #[serde(deserialize_with = "lenient_u64")]
    pub game_id: u64,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub uploader: Option<Uploader>,
    #[serde(default)]
    pub picture_url: Option<String>,
    /// The category's name.
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub adult_content: Option<bool>,
    #[serde(default)]
    pub mod_requirements: Option<ModRequirements>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Uploader {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub member_id: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModRequirements {
    #[serde(default)]
    pub nexus_requirements: RequirementPage,
    #[serde(default)]
    pub dlc_requirements: Vec<DlcRequirement>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequirementPage {
    #[serde(default)]
    pub nodes: Vec<Requirement>,
    #[serde(default)]
    pub total_count: u64,
}

/// A mod another mod needs (`ModRequirement`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Requirement {
    #[serde(deserialize_with = "id_string")]
    pub id: String,
    /// The required mod's game, Nexus Mods' numeric id as text.
    #[serde(default, deserialize_with = "id_string")]
    pub game_id: String,
    #[serde(default, deserialize_with = "id_string")]
    pub mod_id: String,
    #[serde(default)]
    pub mod_name: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub external_requirement: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlcRequirement {
    #[serde(default)]
    pub game_expansion: Option<GameExpansion>,
    #[serde(default)]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct GameExpansion {
    #[serde(default, deserialize_with = "id_string")]
    pub id: String,
    #[serde(default)]
    pub name: String,
}

/// Upstream's `modsByUid` with `getModRequirementsInfo()`, plus the mod
/// details `retrieveModInfo` reads, by game and mod id.
pub const MODS_QUERY: &str = "query legacyMods($ids: [CompositeIdInput!]!) { legacyMods(ids: $ids) { nodes { \
    modId gameId name summary description author uploader { name memberId } pictureUrl category adultContent \
    modRequirements(skipDisabledRequirements: true) { \
    nexusRequirements(count: 10) { nodes { id gameId modId modName notes url externalRequirement } totalCount } \
    dlcRequirements { gameExpansion { id name } notes } } } } }";

/// How many mods one `legacyMods` request asks for.
pub const MODS_PER_REQUEST: usize = 50;

impl NexusClient {
    /// `GET /v1/games/{domain}` (upstream `getGameInfo`).
    pub async fn game_info(&self, domain: &str) -> Result<NexusGame> {
        self.get(&format!("/v1/games/{domain}")).await
    }

    /// The user's endorsements, every game (`GET /v1/user/endorsements`).
    pub async fn endorsements(&self) -> Result<Vec<Endorsement>> {
        self.get("/v1/user/endorsements").await
    }

    /// The user's tracked mods, every game (`GET /v1/user/tracked_mods`).
    pub async fn tracked_mods(&self) -> Result<Vec<TrackedMod>> {
        self.get("/v1/user/tracked_mods").await
    }

    /// Endorse a mod, or take the endorsement back ("abstain"):
    /// `POST /v1/games/{domain}/mods/{id}/endorse|abstain` with the installed
    /// version. Returns the new status ("Endorsed", "Abstained"). A refusal is
    /// a [`NexusError::Http`] whose message starts with the API's code
    /// (`NOT_DOWNLOADED_MOD`, `TOO_SOON_AFTER_DOWNLOAD`, `IS_OWN_MOD`) when it gave one.
    pub async fn endorse_mod(&self, domain: &str, mod_id: u64, version: &str, endorse: bool) -> Result<String> {
        let url = format!("{}/v1/games/{domain}/mods/{mod_id}/{}", self.api_base(), if endorse { "endorse" } else { "abstain" });
        let body = json!({ "Version": version });
        let v: Value = self.send_coded(|| Ok(self.request(reqwest::Method::POST, &url)?.json(&body))).await?;
        Ok(v.get("status").and_then(Value::as_str).map(capitalize).unwrap_or_else(|| if endorse { "Endorsed".into() } else { "Abstained".into() }))
    }

    /// Track or untrack a mod (`POST` / `DELETE /v1/user/tracked_mods?domain_name=…`
    /// with `mod_id` in the form). Untracking a mod that isn't tracked is fine.
    pub async fn set_tracked(&self, domain: &str, mod_id: u64, tracked: bool) -> Result<()> {
        let url = format!("{}/v1/user/tracked_mods?domain_name={domain}", self.api_base());
        let method = if tracked { reqwest::Method::POST } else { reqwest::Method::DELETE };
        let form = format!("mod_id={mod_id}");
        let result: Result<Value> = self
            .send_coded(|| {
                Ok(self
                    .request(method.clone(), &url)?
                    .header("Content-Type", "application/x-www-form-urlencoded")
                    .body(form.clone()))
            })
            .await;
        match result {
            Ok(_) => Ok(()),
            Err(e) if !tracked && matches!(e.downcast_ref::<NexusError>(), Some(NexusError::Http { status: 404, .. })) => {
                tracing::info!(mod_id, "mod tracking state out of sync between server and Vortex RS");
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    /// Details and requirements of mods of one game (GraphQL `legacyMods`),
    /// [`MODS_PER_REQUEST`] at a time. Mods Nexus Mods doesn't return (hidden,
    /// deleted) are left out.
    pub async fn mods_details(&self, game_id: u64, mod_ids: &[u64]) -> Result<Vec<ModDetails>> {
        #[derive(Deserialize)]
        struct Page {
            #[serde(default)]
            nodes: Vec<ModDetails>,
        }
        let mut out = Vec::new();
        for chunk in mod_ids.chunks(MODS_PER_REQUEST) {
            let ids: Vec<Value> = chunk.iter().map(|m| json!({ "gameId": game_id, "modId": m })).collect();
            let page: Page = self.graphql(MODS_QUERY, json!({ "ids": ids }), "legacyMods").await?;
            out.extend(page.nodes);
        }
        Ok(out)
    }

    /// Like `send_json`, but a refusal keeps the API's `code` in its message.
    async fn send_coded<T: serde::de::DeserializeOwned>(
        &self,
        build: impl Fn() -> Result<reqwest::RequestBuilder>,
    ) -> Result<T> {
        let mut attempt = 0;
        loop {
            self.wait_quota().await;
            let resp = build()?.send().await.context("contacting Nexus Mods")?;
            self.record_limits(&resp);
            let status = resp.status();
            if status.as_u16() == 429 {
                attempt += 1;
                if attempt > 2 {
                    return Err(NexusError::RateLimited.into());
                }
                tokio::time::sleep(Duration::from_secs(attempt)).await;
                continue;
            }
            let text = resp.text().await?;
            if !status.is_success() {
                let v = serde_json::from_str::<Value>(&text).unwrap_or(Value::Null);
                let field = |k: &str| v.get(k).and_then(|m| m.as_str()).unwrap_or("").to_string();
                let parts: Vec<String> =
                    [field("code"), field("message"), field("error")].into_iter().filter(|s| !s.is_empty()).collect();
                let message = if parts.is_empty() { text.chars().take(200).collect() } else { parts.join(": ") };
                return Err(NexusError::Http { status: status.as_u16(), message }.into());
            }
            if text.trim().is_empty() {
                return serde_json::from_value(Value::Null).context("empty response from Nexus Mods");
            }
            return serde_json::from_str(&text)
                .with_context(|| format!("unexpected response from Nexus Mods: {}", text.chars().take(200).collect::<String>()));
        }
    }
}

/// "endorsed" → "Endorsed" (upstream `_.capitalize`).
pub fn capitalize(s: &str) -> String {
    let lower = s.to_lowercase();
    let mut c = lower.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mod_details_parse_ids_as_numbers_or_text() {
        let v = json!({
            "modId": 12604, "gameId": "1704", "name": "SkyUI", "category": "User Interface",
            "uploader": { "name": "schlangster", "memberId": 28794 },
            "modRequirements": { "nexusRequirements": { "nodes": [
                { "id": 77, "gameId": "1704", "modId": "30379", "modName": "SKSE64", "notes": null, "url": "", "externalRequirement": false }
            ], "totalCount": 1 }, "dlcRequirements": [] }
        });
        let m: ModDetails = serde_json::from_value(v).unwrap();
        assert_eq!((m.mod_id, m.game_id), (12604, 1704));
        let r = &m.mod_requirements.unwrap().nexus_requirements.nodes[0];
        assert_eq!((r.id.as_str(), r.mod_id.as_str(), r.game_id.as_str()), ("77", "30379", "1704"));
        assert_eq!(capitalize("ENDORSED"), "Endorsed");
    }
}
