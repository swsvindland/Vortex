//! Cyberpunk 2077 support (port of the "Cyberpunk 2077 Support for Vortex" extension).
//! PLACEHOLDER: replaced by the full port.

use std::sync::Arc;

use crate::gamestore::StoreIds;
use crate::games::{GameSupport, ModType};
use crate::install::Installer;

pub struct Cyberpunk2077;

impl GameSupport for Cyberpunk2077 {
    fn id(&self) -> &'static str {
        "cyberpunk2077"
    }
    fn name(&self) -> &'static str {
        "Cyberpunk 2077"
    }
    fn nexus_domain(&self) -> &'static str {
        "cyberpunk2077"
    }
    fn store_ids(&self) -> StoreIds {
        StoreIds { steam_app_id: Some("1091500"), gog_id: Some("1423049311"), epic_app_name: None }
    }
    fn required_files(&self) -> &'static [&'static str] {
        &["bin/x64/Cyberpunk2077.exe"]
    }
    fn executable(&self) -> &'static str {
        "bin/x64/Cyberpunk2077.exe"
    }
    fn installers(&self) -> Vec<Arc<dyn Installer>> {
        Vec::new()
    }
    fn mod_types(&self) -> Vec<ModType> {
        Vec::new()
    }
}
