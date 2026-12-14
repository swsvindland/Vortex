//! The XmlScript model (`fomod/ModuleConfig.xml`, schema versions 1.0–5.0)
//! and its lenient parser.
//!
//! Only XML that is not well-formed is an error. Schema violations are
//! tolerated the way users expect from other mod managers: element and
//! attribute names and enumeration values match case-insensitively, unknown
//! values fall back to the schema defaults, missing pieces count as empty.

use std::cmp::Ordering;

use anyhow::Result;
use roxmltree::{Document, Node, ParsingOptions};

use super::decode;
use crate::install::paths;

/// How a group restricts the selection of its plugins (`type="Select…"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GroupType {
    AtLeastOne,
    AtMostOne,
    ExactlyOne,
    All,
    Any,
}

/// A plugin's type: decides whether it is preselected, forced, or unusable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PluginType {
    Required,
    Optional,
    Recommended,
    NotUsable,
    CouldBeUsable,
}

/// The state a `fileDependency` asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FileState {
    Active,
    Inactive,
    Missing,
}

/// A (composite) dependency: `visible`, `dependencies`, `moduleDependencies`.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Condition {
    /// `operator="And"` (the default). Empty: always true.
    All(Vec<Condition>),
    /// `operator="Or"`. Empty: always true.
    Any(Vec<Condition>),
    /// `flagDependency`: the flag currently has this value ("" matches an unset flag).
    Flag { name: String, value: String },
    /// `fileDependency`.
    File { path: String, state: FileState },
    /// `gameDependency`, `fommDependency` and other version checks that are
    /// not evaluated; treated as satisfied.
    Satisfied,
}

impl Default for Condition {
    fn default() -> Self {
        Condition::All(Vec::new())
    }
}

/// A `<file>` or `<folder>` entry. Paths are normalized: `/` separators, no
/// empty, `.` or `..` components, no leading or trailing separator.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct FileEntry {
    /// Relative to the FOMOD root (the folder containing `fomod/`).
    pub source: String,
    /// Relative to the mod folder, already defaulted: a missing destination
    /// is the source; an empty one is the source for files and the mod root
    /// for folders.
    pub destination: String,
    pub is_folder: bool,
    pub priority: i64,
    pub always_install: bool,
    pub install_if_usable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum TypeDescriptor {
    /// `<type name="…"/>`.
    Fixed(PluginType),
    /// `<dependencyType>`: the first pattern whose condition holds decides,
    /// otherwise `default`.
    Conditional { default: PluginType, patterns: Vec<(Condition, PluginType)> },
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Plugin {
    pub name: String,
    /// Shown in the installer dialog, lines trimmed.
    pub description: String,
    /// `<image path>`, normalized, relative to the FOMOD root.
    pub image: Option<String>,
    pub files: Vec<FileEntry>,
    /// `conditionFlags` set while the plugin is selected: (flag, value).
    pub flags: Vec<(String, String)>,
    pub type_descriptor: TypeDescriptor,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Group {
    pub name: String,
    pub kind: GroupType,
    /// In display order (the `order` attribute applied); a plugin's index
    /// here is the `idx` recorded in collection choices.
    pub plugins: Vec<Plugin>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct Step {
    pub name: String,
    pub visible: Condition,
    /// In display order.
    pub groups: Vec<Group>,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct ConditionalFiles {
    pub condition: Condition,
    pub files: Vec<FileEntry>,
}

/// A parsed `ModuleConfig.xml`.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ModuleConfig {
    pub module_name: String,
    /// `<moduleImage path>`, normalized, relative to the FOMOD root.
    pub module_image: Option<String>,
    pub module_dependencies: Condition,
    pub required_files: Vec<FileEntry>,
    /// In the order they are presented (the `order` attribute applied).
    pub steps: Vec<Step>,
    pub conditional_files: Vec<ConditionalFiles>,
}

impl ModuleConfig {
    /// Parse the raw bytes of a `ModuleConfig.xml` in any encoding seen in the wild.
    pub(super) fn parse(bytes: &[u8]) -> Result<Self> {
        let text = decode::decode(bytes);
        let xml = decode::strip_prolog(&text);
        match parse_document(xml) {
            Ok(doc) => Ok(Self::from_root(doc.root_element())),
            Err(err) => {
                let repaired = decode::escape_stray_ampersands(xml);
                if repaired == xml {
                    return Err(err.into());
                }
                parse_document(&repaired)
                    .map(|doc| Self::from_root(doc.root_element()))
                    // Report the error in the file as written.
                    .map_err(|_| anyhow::Error::from(err))
            }
        }
    }

    fn from_root(root: Node) -> Self {
        let steps = if let Some(list) = child(root, "installSteps") {
            let mut steps: Vec<Step> = children(list, "installStep").map(parse_step).collect();
            sort_by_order(&mut steps, order_of(list), |s| s.name.as_str());
            steps
        } else if let Some(groups) = child(root, "optionalFileGroups") {
            // Schema 1.0 has no steps, just one page of groups.
            vec![Step { name: String::new(), visible: Condition::default(), groups: parse_groups(groups) }]
        } else {
            Vec::new()
        };

        let conditional_files = child(root, "conditionalFileInstalls")
            .and_then(|c| child(c, "patterns"))
            .map(|patterns| {
                children(patterns, "pattern")
                    .map(|pattern| ConditionalFiles {
                        condition: child(pattern, "dependencies").map(parse_condition).unwrap_or_default(),
                        files: child(pattern, "files").map(parse_files).unwrap_or_default(),
                    })
                    .collect()
            })
            .unwrap_or_default();

        ModuleConfig {
            module_name: child(root, "moduleName").map(text_of).unwrap_or_default().trim().to_string(),
            module_image: child(root, "moduleImage").and_then(image_path),
            module_dependencies: child(root, "moduleDependencies").map(parse_condition).unwrap_or_default(),
            required_files: child(root, "requiredInstallFiles").map(parse_files).unwrap_or_default(),
            steps,
            conditional_files,
        }
    }
}

fn parse_document(xml: &str) -> std::result::Result<Document<'_>, roxmltree::Error> {
    Document::parse_with_options(xml, ParsingOptions { allow_dtd: true, ..ParsingOptions::default() })
}

fn parse_step(node: Node) -> Step {
    Step {
        name: attr(node, "name").unwrap_or_default().to_string(),
        visible: child(node, "visible").map(parse_condition).unwrap_or_default(),
        groups: child(node, "optionalFileGroups").map(parse_groups).unwrap_or_default(),
    }
}

fn parse_groups(list: Node) -> Vec<Group> {
    let mut groups: Vec<Group> = children(list, "group").map(parse_group).collect();
    sort_by_order(&mut groups, order_of(list), |g| g.name.as_str());
    groups
}

fn parse_group(node: Node) -> Group {
    let mut plugins = Vec::new();
    if let Some(list) = child(node, "plugins") {
        plugins = children(list, "plugin").map(parse_plugin).collect();
        sort_by_order(&mut plugins, order_of(list), |p| p.name.as_str());
    }
    let kind = match attr(node, "type").map(|t| t.trim().to_ascii_lowercase()).as_deref() {
        Some("selectatleastone") => GroupType::AtLeastOne,
        Some("selectatmostone") => GroupType::AtMostOne,
        Some("selectexactlyone") => GroupType::ExactlyOne,
        Some("selectall") => GroupType::All,
        _ => GroupType::Any,
    };
    Group { name: attr(node, "name").unwrap_or_default().to_string(), kind, plugins }
}

fn parse_plugin(node: Node) -> Plugin {
    let flags = child(node, "conditionFlags")
        .map(|flags| {
            children(flags, "flag")
                .map(|flag| {
                    (attr(flag, "name").unwrap_or_default().trim().to_string(), text_of(flag).trim().to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    Plugin {
        name: attr(node, "name").unwrap_or_default().to_string(),
        description: child(node, "description").map(|d| tidy_text(&text_of(d))).unwrap_or_default(),
        image: child(node, "image").and_then(image_path),
        files: child(node, "files").map(parse_files).unwrap_or_default(),
        flags,
        type_descriptor: child(node, "typeDescriptor")
            .map(parse_type_descriptor)
            .unwrap_or(TypeDescriptor::Fixed(PluginType::Optional)),
    }
}

/// The `path` of an image element, if it names one.
fn image_path(node: Node) -> Option<String> {
    attr(node, "path").map(normalize_path).filter(|p| !p.is_empty())
}

/// Descriptions are indented and wrapped with the XML: trim every line and
/// drop leading and trailing blank lines, keeping the author's line breaks.
fn tidy_text(raw: &str) -> String {
    let lines: Vec<&str> = raw.lines().map(str::trim).collect();
    lines.join("\n").trim_matches('\n').to_string()
}

fn parse_type_descriptor(node: Node) -> TypeDescriptor {
    let type_of = |n: Node| plugin_type(attr(n, "name"));
    let Some(dependent) = child(node, "dependencyType") else {
        return TypeDescriptor::Fixed(child(node, "type").map_or(PluginType::Optional, type_of));
    };
    let default = child(dependent, "defaultType").map_or(PluginType::Optional, type_of);
    let patterns = child(dependent, "patterns")
        .map(|patterns| {
            children(patterns, "pattern")
                .map(|pattern| {
                    (
                        child(pattern, "dependencies").map(parse_condition).unwrap_or_default(),
                        child(pattern, "type").map_or(default, type_of),
                    )
                })
                .collect()
        })
        .unwrap_or_default();
    TypeDescriptor::Conditional { default, patterns }
}

fn plugin_type(name: Option<&str>) -> PluginType {
    match name.map(|n| n.trim().to_ascii_lowercase()).as_deref() {
        Some("required") => PluginType::Required,
        Some("recommended") => PluginType::Recommended,
        Some("notusable") => PluginType::NotUsable,
        Some("couldbeusable") => PluginType::CouldBeUsable,
        _ => PluginType::Optional,
    }
}

/// A composite dependency element: its children are combined with its `operator`.
fn parse_condition(node: Node) -> Condition {
    let parts = node
        .children()
        .filter(Node::is_element)
        .map(|part| {
            let kind = part.tag_name().name();
            if kind.eq_ignore_ascii_case("flagDependency") {
                Condition::Flag {
                    name: attr(part, "flag").unwrap_or_default().trim().to_string(),
                    value: attr(part, "value").unwrap_or_default().trim().to_string(),
                }
            } else if kind.eq_ignore_ascii_case("fileDependency") {
                let state = match attr(part, "state").map(|s| s.trim().to_ascii_lowercase()).as_deref() {
                    Some("inactive") => FileState::Inactive,
                    Some("missing") => FileState::Missing,
                    _ => FileState::Active,
                };
                Condition::File { path: normalize_path(attr(part, "file").unwrap_or_default()), state }
            } else if kind.eq_ignore_ascii_case("dependencies") {
                parse_condition(part)
            } else {
                // gameDependency, fommDependency, foseDependency, ...
                Condition::Satisfied
            }
        })
        .collect();
    if attr(node, "operator").is_some_and(|op| op.trim().eq_ignore_ascii_case("or")) {
        Condition::Any(parts)
    } else {
        Condition::All(parts)
    }
}

fn parse_files(list: Node) -> Vec<FileEntry> {
    list.children()
        .filter(Node::is_element)
        .filter_map(|node| {
            let kind = node.tag_name().name();
            let is_folder = kind.eq_ignore_ascii_case("folder");
            (is_folder || kind.eq_ignore_ascii_case("file")).then(|| parse_file(node, is_folder))
        })
        .collect()
}

fn parse_file(node: Node, is_folder: bool) -> FileEntry {
    let source = normalize_path(attr(node, "source").unwrap_or_default());
    let destination = match attr(node, "destination") {
        // Schema: "If omitted, the destination is the same as the source."
        None => source.clone(),
        Some(raw) if is_folder => normalize_path(raw),
        Some(raw) if raw.trim().is_empty() => source.clone(),
        Some(raw) => {
            let destination = normalize_path(raw);
            // `destination="Data\"` on a file names a folder, not a file.
            if destination.is_empty() || raw.trim_end().ends_with(['/', '\\']) {
                paths::join(&destination, paths::file_name(&source))
            } else {
                destination
            }
        }
    };
    FileEntry {
        source,
        destination,
        is_folder,
        priority: attr(node, "priority").and_then(|p| p.trim().parse().ok()).unwrap_or(0),
        always_install: flag_attr(node, "alwaysInstall"),
        install_if_usable: flag_attr(node, "installIfUsable"),
    }
}

/// Normalize a path from the script: either separator, no empty or `.`
/// components, `..` resolved without ever leaving the root.
pub(super) fn normalize_path(raw: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in raw.trim().split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    parts.join("/")
}

/// `order` attribute of step, group and plugin lists. The schema default is
/// `Ascending`, so lists without the attribute are sorted alphabetically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Explicit,
    Ascending,
    Descending,
}

fn order_of(list: Node) -> Order {
    match attr(list, "order").map(|o| o.trim().to_ascii_lowercase()).as_deref() {
        Some("explicit") => Order::Explicit,
        Some("descending") => Order::Descending,
        _ => Order::Ascending,
    }
}

fn sort_by_order<T>(items: &mut [T], order: Order, name: impl Fn(&T) -> &str) {
    let compare = |a: &T, b: &T| compare_names(name(a), name(b));
    match order {
        Order::Explicit => {}
        Order::Ascending => items.sort_by(compare),
        Order::Descending => items.sort_by(|a, b| compare(b, a)),
    }
}

/// Case-insensitive, like the culture-aware comparisons of upstream's UI.
fn compare_names(a: &str, b: &str) -> Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

fn is_element_named(node: &Node, name: &str) -> bool {
    node.is_element() && node.tag_name().name().eq_ignore_ascii_case(name)
}

fn child<'a, 'i>(node: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    node.children().find(|c| is_element_named(c, name))
}

fn children<'a, 'i>(node: Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children().filter(move |c| is_element_named(c, name))
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.attributes().find(|a| a.name().eq_ignore_ascii_case(name)).map(|a| a.value())
}

fn flag_attr(node: Node, name: &str) -> bool {
    attr(node, name).is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes"))
}

fn text_of(node: Node) -> String {
    node.descendants().filter(Node::is_text).filter_map(|n| n.text()).collect()
}
