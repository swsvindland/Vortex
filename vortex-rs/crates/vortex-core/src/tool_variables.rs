//! Variables in a tool's command line arguments (upstream
//! `tool_variables_base`, applied like `ExtensionManager.runExecutable`):
//! `{PROFILE_ID}`, `{PROFILE_NAME}`, `{PROFILE_PATH}`, `{APPDATA}`, `{HOME}`
//! and every environment variable (upper case), with `string-template`'s
//! rules: an unknown `{NAME}` becomes nothing, `{{NAME}}` stays `{NAME}`.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use regex::Regex;

use crate::engine::Engine;

static VARIABLE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{([0-9a-zA-Z_]+)\}").unwrap());

/// `string-template`'s `format(arg, vars)`.
pub fn apply(arg: &str, vars: &BTreeMap<String, String>) -> String {
    let bytes = arg.as_bytes();
    VARIABLE
        .replace_all(arg, |c: &regex::Captures| {
            let m = c.get(0).unwrap();
            let name = &c[1];
            let escaped = m.start() > 0 && bytes[m.start() - 1] == b'{' && bytes.get(m.end()) == Some(&b'}');
            if escaped { name.to_string() } else { vars.get(name).cloned().unwrap_or_default() }
        })
        .into_owned()
}

impl Engine {
    /// The variables for a tool started with `tool_env` added to the environment.
    pub fn tool_variables(&self, tool_env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut vars: BTreeMap<String, String> = std::env::vars().map(|(k, v)| (k.to_uppercase(), v)).collect();
        vars.extend(tool_env.iter().map(|(k, v)| (k.to_uppercase(), v.clone())));
        // Upstream `getVortexPath("appData")`: the roaming application data folder.
        if let Some(d) = dirs::config_dir() {
            vars.insert("APPDATA".into(), d.display().to_string());
        }
        if let Some(d) = dirs::home_dir() {
            vars.insert("HOME".into(), d.display().to_string());
        }
        let s = self.snapshot();
        if let (Some(game), Some(profile)) = (&s.game, s.game_state.active_profile()) {
            vars.insert("PROFILE_ID".into(), profile.id.clone());
            vars.insert("PROFILE_NAME".into(), profile.name.clone());
            vars.insert("PROFILE_PATH".into(), self.paths.profile_dir(&game.id, &profile.id).display().to_string());
        } else {
            tracing::warn!("starting a tool with no active profile");
        }
        vars
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_template_rules() {
        let vars: BTreeMap<String, String> = [("PROFILE_ID", "abc"), ("HOME", "C:\\Users\\me")].map(|(k, v)| (k.to_string(), v.to_string())).into();
        assert_eq!(apply("-profile={PROFILE_ID}", &vars), "-profile=abc");
        assert_eq!(apply("{HOME}\\x {PROFILE_ID}", &vars), "C:\\Users\\me\\x abc");
        assert_eq!(apply("{UNKNOWN}rest", &vars), "rest");
        assert_eq!(apply("{{PROFILE_ID}}", &vars), "{PROFILE_ID}");
        assert_eq!(apply("{not a var} {}", &vars), "{not a var} {}");
        assert_eq!(apply("plain", &vars), "plain");
    }
}
