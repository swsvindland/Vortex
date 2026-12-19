//! Larian's LSX files (XML): a pak's `meta.lsx` and the game's
//! `modsettings.lsx` (upstream `util.ts` and `loadOrder.ts`, which go through
//! xml2js). The document is kept as elements and attributes so writing
//! `modsettings.lsx` back keeps everything the game put there.

use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// An element: LSX has no text content, only elements and attributes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Element {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub children: Vec<Element>,
}

impl Element {
    pub fn new(name: &str) -> Self {
        Element { name: name.to_string(), attrs: Vec::new(), children: Vec::new() }
    }

    pub fn with_attr(mut self, key: &str, value: &str) -> Self {
        self.attrs.push((key.to_string(), value.to_string()));
        self
    }

    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    /// The `<name id="id">` child (upstream `findNode`).
    pub fn child(&self, name: &str, id: &str) -> Option<&Element> {
        self.children.iter().find(|c| c.name == name && c.attr("id") == Some(id))
    }

    pub fn child_mut(&mut self, name: &str, id: &str) -> Option<&mut Element> {
        self.children.iter_mut().find(|c| c.name == name && c.attr("id") == Some(id))
    }

    /// The first `<children>` element, made if missing.
    pub fn children_el(&mut self) -> &mut Element {
        if let Some(i) = self.children.iter().position(|c| c.name == "children") {
            return &mut self.children[i];
        }
        self.children.push(Element::new("children"));
        self.children.last_mut().expect("just pushed")
    }

    /// `<node id=…>` elements in the first `<children>`.
    pub fn nodes(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter(|c| c.name == "children").take(1).flat_map(|c| c.children.iter().filter(|n| n.name == "node"))
    }

    /// The value of `<attribute id="id" value=…>`.
    pub fn attribute(&self, id: &str) -> Option<&str> {
        self.children.iter().find(|c| c.name == "attribute" && c.attr("id") == Some(id)).and_then(|a| a.attr("value"))
    }
}

/// A parsed LSX document: the root element (`<save>`).
pub fn parse(text: &str) -> Result<Element> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let doc = roxmltree::Document::parse(text).map_err(|e| anyhow!("{e}"))?;
    fn convert(n: roxmltree::Node) -> Element {
        Element {
            name: n.tag_name().name().to_string(),
            attrs: n.attributes().map(|a| (a.name().to_string(), a.value().to_string())).collect(),
            children: n.children().filter(|c| c.is_element()).map(convert).collect(),
        }
    }
    Ok(convert(doc.root_element()))
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// The document as the game writes it: four spaces per level, empty
/// elements closed in place.
pub fn to_string(root: &Element) -> String {
    fn write(e: &Element, depth: usize, out: &mut String) {
        out.push_str(&"    ".repeat(depth));
        out.push('<');
        out.push_str(&e.name);
        for (k, v) in &e.attrs {
            out.push_str(&format!(" {k}=\"{}\"", escape(v)));
        }
        if e.children.is_empty() {
            out.push_str("/>\n");
            return;
        }
        out.push_str(">\n");
        for c in &e.children {
            write(c, depth + 1, out);
        }
        out.push_str(&"    ".repeat(depth));
        out.push_str(&format!("</{}>\n", e.name));
    }
    let mut out = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    write(root, 0, &mut out);
    out
}

//
// meta.lsx
//

/// What Vortex knows about a pak (upstream `IPakInfo`), kept in the load
/// order entry's `data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PakInfo {
    pub author: String,
    pub description: String,
    pub folder: String,
    pub md5: String,
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub uuid: String,
    pub version: String,
    pub publish_handle: String,
    /// The pak has no meta.lsx: the game lists it itself (locked, never exported).
    pub is_listed: bool,
}

/// A stable stand-in UUID for a pak without one (upstream makes a random
/// one on every read).
fn uuid_for(name: &str) -> String {
    use md5::{Digest, Md5};
    let h = hex::encode(Md5::digest(name.to_lowercase().as_bytes()));
    format!("{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32])
}

/// `extractPakInfoImpl`: `meta` is the pak's meta.lsx, if it has one.
pub fn pak_info(pak_stem: &str, meta: Option<&str>) -> Result<PakInfo> {
    let doc = meta.map(parse).transpose().context("the pak's meta.lsx is invalid")?;
    let module = doc.as_ref().and_then(|save| {
        save.child("region", "Config")?.child("node", "root")?.nodes().find(|n| n.attr("id") == Some("ModuleInfo"))
    });
    let attr = |id: &str, fallback: &dyn Fn() -> String| {
        module.and_then(|m| m.attribute(id)).map(String::from).unwrap_or_else(fallback)
    };
    Ok(PakInfo {
        author: attr("Author", &|| "Unknown".into()),
        description: attr("Description", &|| "Missing".into()),
        folder: attr("Folder", &|| pak_stem.into()),
        md5: attr("MD5", &String::new),
        name: attr("Name", &|| pak_stem.into()),
        kind: attr("Type", &|| "Adventure".into()),
        uuid: attr("UUID", &|| uuid_for(pak_stem)),
        version: attr("Version64", &|| "1".into()),
        publish_handle: attr("PublishHandle", &|| "0".into()),
        is_listed: meta.is_none(),
    })
}

//
// modsettings.lsx
//

/// How the game lists mods in modsettings.lsx, by its version
/// (`getDefaultModSettingsFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// Before 4.50.22: `ModOrder` plus `Mods`, FixedString UUIDs.
    PreV6,
    /// 4.50.22 (patch 6).
    V6,
    /// 4.58.49 (patch 7): no `ModOrder`, the `Mods` list is the order.
    V7,
    /// 4.67.58 (patch 8).
    V8,
}

impl Format {
    /// From the game's `bin/bg3.exe` file version; v8 when unknown.
    pub fn for_version(version: Option<&str>) -> Format {
        let Some(v) = version else { return Format::V8 };
        let parts: Vec<u64> = v.split('.').take(3).map(|p| p.trim().parse().unwrap_or(0)).collect();
        let v = (parts.first().copied().unwrap_or(0), parts.get(1).copied().unwrap_or(0), parts.get(2).copied().unwrap_or(0));
        if v >= (4, 67, 58) {
            Format::V8
        } else if v >= (4, 58, 49) {
            Format::V7
        } else if v >= (4, 50, 22) {
            Format::V6
        } else {
            Format::PreV6
        }
    }

    fn lists_in_mods(self) -> bool {
        matches!(self, Format::V7 | Format::V8)
    }

    /// The file a fresh profile starts with (`DEFAULT_MOD_SETTINGS_*`).
    pub fn default_document(self) -> Element {
        let (version, folder, uuid, uuid_type) = match self {
            Format::V8 => (("4", "8", "0", "10"), "GustavX", "cb555efe-2d9e-131f-8195-a89329d218ea", "guid"),
            Format::V7 => (("4", "7", "1", "200"), "GustavDev", "28ac9ce2-2aba-8cda-b3b5-6e922f71b6b8", "guid"),
            Format::V6 | Format::PreV6 => {
                (("4", "0", "10", "100"), "GustavDev", "28ac9ce2-2aba-8cda-b3b5-6e922f71b6b8", "FixedString")
            }
        };
        let attribute = |id: &str, ty: &str, value: &str| {
            Element::new("attribute").with_attr("id", id).with_attr("type", ty).with_attr("value", value)
        };
        let mut gustav = Element::new("node").with_attr("id", "ModuleShortDesc");
        gustav.children = vec![
            attribute("Folder", "LSString", folder),
            attribute("MD5", "LSString", ""),
            attribute("Name", "LSString", folder),
        ];
        if self.lists_in_mods() {
            gustav.children.push(attribute("PublishHandle", "uint64", "0"));
        }
        gustav.children.push(attribute("UUID", uuid_type, uuid));
        gustav.children.push(attribute("Version64", "int64", "36028797018963968"));
        let mut mods = Element::new("node").with_attr("id", "Mods");
        mods.children_el().children.push(gustav);
        let mut root = Element::new("node").with_attr("id", "root");
        if !self.lists_in_mods() {
            let mut order = Element::new("node").with_attr("id", "ModOrder");
            order.children.push(Element::new("children"));
            root.children_el().children.push(order);
        }
        root.children_el().children.push(mods);
        let mut region = Element::new("region").with_attr("id", "ModuleSettings");
        region.children.push(root);
        let mut save = Element::new("save");
        save.children.push(
            Element::new("version")
                .with_attr("major", version.0)
                .with_attr("minor", version.1)
                .with_attr("revision", version.2)
                .with_attr("build", version.3),
        );
        save.children.push(region);
        save
    }
}

fn settings_root(doc: &mut Element) -> Result<&mut Element> {
    doc.child_mut("region", "ModuleSettings")
        .and_then(|r| r.child_mut("node", "root"))
        .ok_or_else(|| anyhow!("modsettings.lsx has no ModuleSettings root"))
}

/// A mod to list in modsettings.lsx.
pub struct Listed<'a> {
    pub info: &'a PakInfo,
}

/// `exportTo`: keep the game's own entries (named "Gustav…"), then list
/// `mods` in order.
pub fn write_mod_list(doc: &mut Element, format: Format, mods: &[Listed]) -> Result<()> {
    let root = settings_root(doc)?;
    let attribute = |id: &str, ty: &str, value: &str| {
        Element::new("attribute").with_attr("id", id).with_attr("type", ty).with_attr("value", value)
    };
    let descriptions: Vec<Element> = mods
        .iter()
        .map(|m| {
            let i = m.info;
            let mut node = Element::new("node").with_attr("id", "ModuleShortDesc");
            node.children = if format.lists_in_mods() {
                vec![
                    attribute("Folder", "LSString", &i.folder),
                    attribute("MD5", "LSString", &i.md5),
                    attribute("Name", "LSString", &i.name),
                    attribute("PublishHandle", "uint64", "0"),
                    attribute("UUID", "guid", &i.uuid),
                    attribute("Version64", "int64", &i.version),
                ]
            } else {
                vec![
                    attribute("Folder", "LSWString", &i.folder),
                    attribute("MD5", "LSString", &i.md5),
                    attribute("Name", "FixedString", &i.name),
                    attribute("UUID", "FixedString", &i.uuid),
                    attribute("Version", "int32", &i.version),
                ]
            };
            node
        })
        .collect();
    {
        let children = root.children_el();
        if !children.children.iter().any(|c| c.name == "node" && c.attr("id") == Some("Mods")) {
            children.children.push(Element::new("node").with_attr("id", "Mods"));
        }
        let mods_node = children.child_mut("node", "Mods").expect("added above");
        let list = mods_node.children_el();
        list.children.retain(|n| n.attribute("Name").is_some_and(|name| name.starts_with("Gustav")));
        list.children.extend(descriptions);
    }
    if !format.lists_in_mods() {
        let order: Vec<Element> = mods
            .iter()
            .map(|m| {
                let mut module = Element::new("node").with_attr("id", "Module");
                module.children.push(attribute("UUID", "FixedString", &m.info.uuid));
                module
            })
            .collect();
        let children = root.children_el();
        if children.child("node", "ModOrder").is_none() {
            let mut node = Element::new("node").with_attr("id", "ModOrder");
            node.children.push(Element::new("children"));
            children.children.insert(0, node);
        }
        let node = children.child_mut("node", "ModOrder").expect("added above");
        node.children_el().children = order;
    }
    Ok(())
}

/// A mod modsettings.lsx lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListedMod {
    pub uuid: String,
    pub name: String,
    pub folder: String,
}

/// The mods modsettings.lsx lists, in its order (`processLsxFile`): the
/// `Mods` list for v7 and later, the `ModOrder` list before. Duplicate
/// UUIDs are dropped after the first; the flag says there were some.
pub fn read_mod_list(doc: &Element, format: Format) -> Result<(Vec<ListedMod>, bool)> {
    let root = doc
        .child("region", "ModuleSettings")
        .and_then(|r| r.child("node", "root"))
        .ok_or_else(|| anyhow!("modsettings.lsx has no ModuleSettings root"))?;
    let mods_node = root.nodes().find(|n| n.attr("id") == Some("Mods"));
    let descriptions: Vec<ListedMod> = mods_node
        .map(|m| {
            m.nodes()
                .filter_map(|n| {
                    Some(ListedMod {
                        uuid: n.attribute("UUID")?.to_string(),
                        name: n.attribute("Name").unwrap_or_default().to_string(),
                        folder: n.attribute("Folder").unwrap_or_default().to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let order_node = root.nodes().find(|n| n.attr("id") == Some("ModOrder"));
    let uuids: Vec<String> = match (format.lists_in_mods(), order_node) {
        (false, Some(order)) => order.nodes().filter_map(|n| n.attribute("UUID").map(String::from)).collect(),
        _ => descriptions.iter().map(|d| d.uuid.clone()).collect(),
    };
    let mut seen = std::collections::HashSet::new();
    let mut duplicates = false;
    let mut out = Vec::new();
    for uuid in uuids {
        if !seen.insert(uuid.clone()) {
            duplicates = true;
            continue;
        }
        let found = descriptions.iter().find(|d| d.uuid == uuid).cloned();
        out.push(found.unwrap_or(ListedMod { uuid, name: String::new(), folder: String::new() }));
    }
    Ok((out, duplicates))
}

/// Read a modsettings.lsx, or `None` when there is none.
pub fn read_file(path: &std::path::Path) -> Result<Option<Element>> {
    match std::fs::read(path) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            Ok(Some(parse(&text).with_context(|| format!("reading {}", path.display()))?))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

/// Write a modsettings.lsx in one go (temp file, then rename).
pub fn write_file(path: &std::path::Path, doc: &Element) -> Result<()> {
    let Some(dir) = path.parent() else { bail!("no folder for {}", path.display()) };
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension("lsx.tmp");
    std::fs::write(&tmp, to_string(doc))?;
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A meta.lsx as mods ship it (the shape of upstream's fixture).
    pub(crate) fn meta_lsx(name: &str, uuid: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<save>
    <version major="4" minor="0" revision="9" build="331"/>
    <region id="Config">
        <node id="root">
            <children>
                <node id="Dependencies"/>
                <node id="ModuleInfo">
                    <attribute id="Author" type="LSWString" value="Someone"/>
                    <attribute id="CharacterCreationLevelName" type="FixedString" value=""/>
                    <attribute id="Description" type="LSWString" value="A &amp; B"/>
                    <attribute id="Folder" type="LSWString" value="{name}_{uuid}"/>
                    <attribute id="MD5" type="LSString" value=""/>
                    <attribute id="MainMenuBackgroundVideo" type="FixedString" value=""/>
                    <attribute id="Name" type="FixedString" value="{name}"/>
                    <attribute id="NumPlayers" type="uint8" value="4"/>
                    <attribute id="PhotoBooth" type="FixedString" value=""/>
                    <attribute id="StartupLevelName" type="FixedString" value=""/>
                    <attribute id="Tags" type="LSWString" value=""/>
                    <attribute id="Type" type="FixedString" value="Add-on"/>
                    <attribute id="UUID" type="FixedString" value="{uuid}"/>
                    <attribute id="Version64" type="int64" value="36028797018963969"/>
                    <children>
                        <node id="PublishVersion">
                            <attribute id="Version64" type="int64" value="36028797018963968"/>
                        </node>
                    </children>
                </node>
            </children>
        </node>
    </region>
</save>
"#
        )
    }

    #[test]
    fn pak_info_reads_meta_lsx() {
        let info = pak_info("ClassMod", Some(&meta_lsx("Class Mod", "aaaaaaaa-1111-2222-3333-bbbbbbbbbbbb"))).unwrap();
        assert_eq!(info.name, "Class Mod");
        assert_eq!(info.uuid, "aaaaaaaa-1111-2222-3333-bbbbbbbbbbbb");
        assert_eq!(info.folder, "Class Mod_aaaaaaaa-1111-2222-3333-bbbbbbbbbbbb");
        assert_eq!(info.description, "A & B");
        assert_eq!(info.kind, "Add-on");
        assert_eq!(info.version, "36028797018963969");
        assert_eq!(info.publish_handle, "0");
        assert!(!info.is_listed);
        // No meta.lsx: named after the pak, listed by the game itself.
        let bare = pak_info("Override", None).unwrap();
        assert_eq!((bare.name.as_str(), bare.folder.as_str(), bare.version.as_str()), ("Override", "Override", "1"));
        assert!(bare.is_listed);
        assert_eq!(bare.uuid, pak_info("Override", None).unwrap().uuid);
        assert!(pak_info("Broken", Some("<save><region")).is_err());
    }

    #[test]
    fn formats_follow_the_game_version() {
        assert_eq!(Format::for_version(Some("4.67.58.1234")), Format::V8);
        assert_eq!(Format::for_version(Some("4.60.0.0")), Format::V7);
        assert_eq!(Format::for_version(Some("4.50.22.0")), Format::V6);
        assert_eq!(Format::for_version(Some("4.1.1.0")), Format::PreV6);
        assert_eq!(Format::for_version(None), Format::V8);
    }

    fn info(name: &str, uuid: &str) -> PakInfo {
        pak_info(name, Some(&meta_lsx(name, uuid))).unwrap()
    }

    #[test]
    fn v8_lists_mods_after_the_game_entry_and_reads_back() {
        let mut doc = Format::V8.default_document();
        let (a, b) = (info("A", "a-uuid"), info("B", "b-uuid"));
        write_mod_list(&mut doc, Format::V8, &[Listed { info: &b }, Listed { info: &a }]).unwrap();
        let text = to_string(&doc);
        assert!(text.contains(r#"<attribute id="UUID" type="guid" value="b-uuid"/>"#));
        assert!(!text.contains("ModOrder"));
        let back = parse(&text).unwrap();
        let (listed, dupes) = read_mod_list(&back, Format::V8).unwrap();
        let names: Vec<&str> = listed.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["GustavX", "B", "A"]);
        assert!(!dupes);
        // Writing again replaces the mods, keeps the game's entry.
        write_mod_list(&mut doc, Format::V8, &[Listed { info: &a }]).unwrap();
        let (listed, _) = read_mod_list(&doc, Format::V8).unwrap();
        assert_eq!(listed.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["GustavX", "A"]);
    }

    #[test]
    fn v6_keeps_a_mod_order_list() {
        let mut doc = Format::V6.default_document();
        let (a, b) = (info("A", "a-uuid"), info("B", "b-uuid"));
        write_mod_list(&mut doc, Format::V6, &[Listed { info: &a }, Listed { info: &b }]).unwrap();
        let text = to_string(&doc);
        assert!(text.contains(r#"<attribute id="Name" type="FixedString" value="A"/>"#));
        let (listed, _) = read_mod_list(&parse(&text).unwrap(), Format::V6).unwrap();
        assert_eq!(listed.iter().map(|m| m.uuid.as_str()).collect::<Vec<_>>(), ["a-uuid", "b-uuid"]);
    }

    #[test]
    fn unknown_content_and_escapes_survive() {
        let text = r#"<?xml version="1.0" encoding="UTF-8"?>
<save>
    <version major="4" minor="8" revision="0" build="500"/>
    <region id="ModuleSettings">
        <node id="root">
            <children>
                <node id="Mods">
                    <children>
                        <node id="ModuleShortDesc">
                            <attribute id="Name" type="LSString" value="GustavX"/>
                            <attribute id="UUID" type="guid" value="g"/>
                        </node>
                        <node id="ModuleShortDesc">
                            <attribute id="Name" type="LSString" value="Old &quot;Mod&quot;"/>
                            <attribute id="UUID" type="guid" value="o"/>
                            <attribute id="UUID" type="guid" value="o"/>
                        </node>
                    </children>
                </node>
                <node id="Extra"><attribute id="Keep" type="bool" value="True"/></node>
            </children>
        </node>
    </region>
</save>"#;
        let mut doc = parse(text).unwrap();
        let (listed, _) = read_mod_list(&doc, Format::V8).unwrap();
        assert_eq!(listed[1].name, "Old \"Mod\"");
        write_mod_list(&mut doc, Format::V8, &[]).unwrap();
        let out = to_string(&doc);
        assert!(out.contains(r#"<node id="Extra">"#) && out.contains(r#"value="True""#));
        assert!(out.contains(r#"build="500""#));
        assert!(!out.contains("Old"));
    }

    #[test]
    fn duplicate_uuids_are_reported_once() {
        let mut doc = Format::V8.default_document();
        let a = info("A", "a-uuid");
        write_mod_list(&mut doc, Format::V8, &[Listed { info: &a }, Listed { info: &a }]).unwrap();
        let (listed, dupes) = read_mod_list(&doc, Format::V8).unwrap();
        assert!(dupes);
        assert_eq!(listed.len(), 2);
    }
}
