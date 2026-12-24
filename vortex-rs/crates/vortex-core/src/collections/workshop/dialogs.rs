//! The questions around making a collection (`collectionCreate.ts`,
//! `util/{showQuickCollectionRestrictionsDialog,profileLink}.ts`,
//! `views/CollectionList/index.tsx`). A collection that was made or updated
//! is left in [`super::WorkshopView::open`] for the app to show.

use std::sync::Arc;

use anyhow::Result;

use super::{Made, check_name, collection_of_profile};
use crate::engine::{Engine, Level};
use crate::question::Question;

const QUICK_COLLECTION: &str = "Quick Collections create a backup of your mod list for easy import by another PC or mod manager. They can be created in a few clicks but do not include all the features of a \"full\" collection.\n\nYour Quick Collection will include:\n•  All mods downloaded from Nexus Mods that are currently enabled and deployed.\n•  Installer choices for mods that support installers (such as FOMODs).\n•  File conflict rules.\n•  Load order rules.\n\nQuick Collections do NOT include:\n•  Mods from sources other than Nexus Mods.\n•  Alterations you have made to mods after installing them.\n•  Outputs of automated tools generated on your PC (FNIS, Script Merger, etc).\n•  Mods that you have created on your PC and added to Vortex.";

impl Engine {
    /// Ask for a name until it is a valid one. `None` when cancelled.
    async fn ask_name(self: &Arc<Self>, title: &str, text: &str, label: &str, value: &str) -> Option<String> {
        let mut value = value.to_string();
        let mut hint = None;
        loop {
            let mut q = Question::new(title, text, &["Cancel", "Create"]).input(label, &value).require_input("Create");
            if let Some(why) = hint.take() {
                q = q.message(vec![why]);
            }
            let answer = self.ask(q).await;
            if !answer.is("Create") {
                return None;
            }
            value = answer.input.unwrap_or_default().trim().to_string();
            match check_name(&value) {
                Ok(()) => return Some(value),
                Err(e) => hint = Some(e.to_string()),
            }
        }
    }

    fn show_workshop_collection(&self, id: &str) {
        self.mutate(|s| s.workshop.open = Some(id.to_string()));
    }

    /// The collection the app should show now, once.
    pub fn take_workshop_open(&self) -> Option<String> {
        self.snapshot().workshop.open.as_ref()?;
        self.mutate(|s| s.workshop.open.take())
    }

    /// "Create a collection → From Profile"; on the Profiles page "Init
    /// Collection" and "Update Collection". Without `profile`, the active one.
    pub fn make_profile_collection(self: &Arc<Self>, profile: Option<&str>) {
        let this = self.clone();
        let profile = profile.map_or_else(|| self.snapshot().game_state.active_profile.clone(), String::from);
        self.spawn(async move { this.profile_collection(&profile).await.map(|_| ()) });
    }

    pub(super) async fn profile_collection(self: &Arc<Self>, profile: &str) -> Result<Option<Made>> {
        let (known, suggestion) = {
            let s = self.snapshot();
            let name = s.game_state.profiles.get(profile).map(|p| p.name.clone()).unwrap_or_default();
            (collection_of_profile(&s.workshop.collections, profile).is_some(), name)
        };
        let name = if known {
            String::new()
        } else {
            let text = "Create a collection containing the mods enabled in your current profile.";
            let label = "Please enter a name for your new collection";
            match self.ask_name("New collection from profile", text, label, &suggestion).await {
                Some(name) => name,
                None => return Ok(None),
            }
        };
        let made = self.create_collection_from_profile(profile, &name)?;
        if made.updated {
            self.notify(Level::Success, format!("Collection updated: {}", made.name));
        }
        self.show_workshop_collection(&made.id);
        Ok(Some(made))
    }

    /// "Create a collection → Empty".
    pub fn make_empty_collection(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            let text = "Create an empty collection which you can manually add mods to.";
            if let Some(name) = this.ask_name("New empty Collection", text, "Collection Name", "").await {
                let id = this.create_empty_collection(&name)?;
                this.show_workshop_collection(&id);
            }
            Ok(())
        });
    }

    /// "Create a collection → Quick Collection".
    pub fn make_quick_collection(self: &Arc<Self>) {
        let this = self.clone();
        self.spawn(async move {
            if this.ask(Question::new("Quick Collection", QUICK_COLLECTION, &["Cancel", "Proceed"])).await.is("Proceed") {
                let name = format!("My mods: {}", chrono::Local::now().format("%d %b %y, %H:%M:%S"));
                let id = this.create_quick_collection(&name)?;
                this.show_workshop_collection(&id);
            }
            Ok(())
        });
    }

    /// "Link Collection" of a profile.
    pub fn ask_link_profile(self: &Arc<Self>, profile: &str) {
        let (this, profile) = (self.clone(), profile.to_string());
        self.spawn(async move {
            let question = {
                let s = this.snapshot();
                let all = &s.workshop.collections;
                // Only a link the user made can be removed.
                let linked = all.values().any(|c| c.profile.as_deref() == Some(profile.as_str()));
                let buttons: &[&str] = if linked { &["Cancel", "Unlink", "Link"] } else { &["Cancel", "Link"] };
                let text = "Select the collection to associate with this profile. \"Update Collection\" will sync this profile's mods into the selected collection.";
                let mut q = Question::new("Link Collection to Profile", text, buttons);
                for c in all.values() {
                    q = q.choice(&c.id, &c.name, None);
                }
                if let Some(c) = collection_of_profile(all, &profile) {
                    q.selected = Some(c.id.clone());
                }
                q
            };
            let answer = this.ask(question).await;
            match answer.choice.as_deref() {
                Some(id) if answer.is("Link") => this.link_profile(&profile, Some(id)),
                _ if answer.is("Unlink") => this.link_profile(&profile, None),
                _ => Ok(()),
            }
        });
    }

    /// "Remove" on a collection in the workshop.
    pub fn ask_remove_workshop_collection(self: &Arc<Self>, id: &str) {
        let (this, id) = (self.clone(), id.to_string());
        self.spawn(async move {
            let Some(name) = this.snapshot().workshop.collections.get(&id).map(|c| c.name.clone()) else { return Ok(()) };
            let text = format!(
                "Deleting a collection will not remove the mods that have been added to it.\n\nAny changes made to this collection since the last upload to Nexus Mods will be lost.\n\nAre you sure you want to remove \"{name}\" from your Workshop?"
            );
            if this.ask(Question::new("Remove Collection (Workshop)", text, &["Cancel", "Remove"])).await.is("Remove") {
                this.remove_workshop_collection(&id)?;
            }
            Ok(())
        });
    }

    /// Whether "Add to Collection..." and "Remove from Collection..." have a
    /// collection to offer for these mods.
    pub fn collection_actions(&self, mods: &[String]) -> (bool, bool) {
        let s = self.snapshot();
        let any = |included: bool| s.workshop.collections.values().any(|c| mods.iter().any(|m| c.member(m).is_some() == included));
        (any(false), any(true))
    }

    /// "Add to Collection..." (`add`) and "Remove from Collection..." of the
    /// Mods page.
    pub fn ask_change_collection(self: &Arc<Self>, mods: Vec<String>, add: bool) {
        let this = self.clone();
        self.spawn(async move {
            let question = {
                let s = this.snapshot();
                let (title, text, button) = if add {
                    ("Add Mods to Collection", "Choose which collection you want the selected mods to be added", "Add")
                } else {
                    ("Remove Mods from Collection", "Please select the (modifiable) collection to remove the mods from", "Remove")
                };
                let mut names: Vec<String> = mods.iter().filter_map(|m| s.game_state.mods.get(m)).map(super::versioned_name).collect();
                names.sort_by_key(|n| n.to_lowercase());
                let mut offered: Vec<_> =
                    s.workshop.collections.values().filter(|c| mods.iter().any(|m| c.member(m).is_none() == add)).collect();
                offered.sort_by_key(|c| c.name.to_lowercase());
                offered.into_iter().fold(Question::new(title, text, &["Cancel", button]).message(names), |q, c| q.choice(&c.id, &c.name, None))
            };
            let answer = this.ask(question).await;
            match answer.choice.as_deref() {
                Some(id) if answer.is("Add") => this.add_to_collection(id, &mods),
                Some(id) if answer.is("Remove") => this.remove_from_collection(id, &mods),
                _ => Ok(()),
            }
        });
    }
}
