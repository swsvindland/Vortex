//! Schema checks for `ModuleConfig.xml`, standing in for the XSD validation
//! of upstream's C# engine (`XmlScriptType.LoadScript(…, validate: true)`).
//!
//! Upstream refuses a script that fails validation with its "Invalid fomod"
//! dialog, and installs it anyway when the user picks Ignore (it reloads
//! the script without validation). The parser in [`super::script`] is lenient
//! either way, so this only finds what the schema would reject, to ask
//! first like upstream does. To avoid asking about scripts upstream
//! accepts, it checks only what every schema version (1.0 to 5.0) agrees on:
//! the XML is well-formed, known elements are spelled with the right case,
//! required attributes are there, and enumerations and numbers are valid.

use roxmltree::{Document, Node, ParsingOptions};

use super::decode;

/// Every element name the schemas know. A name that matches one of these
/// only when case is ignored is invalid in every version.
const ELEMENTS: &[&str] = &[
    "config",
    "moduleName",
    "moduleImage",
    "moduleDependencies",
    "requiredInstallFiles",
    "installSteps",
    "installStep",
    "visible",
    "optionalFileGroups",
    "group",
    "plugins",
    "plugin",
    "description",
    "image",
    "files",
    "file",
    "folder",
    "conditionFlags",
    "flag",
    "typeDescriptor",
    "type",
    "dependencyType",
    "defaultType",
    "patterns",
    "pattern",
    "dependencies",
    "fileDependency",
    "flagDependency",
    "gameDependency",
    "fommDependency",
    "conditionalFileInstalls",
];

/// Attributes an element must have.
const REQUIRED: &[(&str, &[&str])] = &[
    ("installStep", &["name"]),
    ("group", &["name", "type"]),
    ("plugin", &["name"]),
    ("file", &["source"]),
    ("folder", &["source"]),
    ("type", &["name"]),
    ("defaultType", &["name"]),
    ("flag", &["name"]),
    ("flagDependency", &["flag", "value"]),
    ("fileDependency", &["file", "state"]),
];

const GROUP_TYPES: &[&str] = &["SelectAtLeastOne", "SelectAtMostOne", "SelectExactlyOne", "SelectAll", "SelectAny"];
const PLUGIN_TYPES: &[&str] = &["Required", "Optional", "Recommended", "NotUsable", "CouldBeUsable"];
const FILE_STATES: &[&str] = &["Missing", "Inactive", "Active"];
const OPERATORS: &[&str] = &["And", "Or"];
const ORDERS: &[&str] = &["Ascending", "Descending", "Explicit"];
const BOOLEANS: &[&str] = &["true", "false", "1", "0"];

/// The first thing in the script that schema validation rejects, as a
/// message for the "Invalid fomod" dialog; `None` when it validates.
pub(super) fn problem(bytes: &[u8]) -> Option<String> {
    let text = decode::decode(bytes);
    let xml = decode::strip_prolog(&text);
    let doc = match Document::parse_with_options(xml, ParsingOptions { allow_dtd: true, ..ParsingOptions::default() }) {
        Ok(doc) => doc,
        Err(err) => return Some(format!("Invalid XML: {err}")),
    };
    let root = doc.root_element();
    if root.tag_name().name() != "config" {
        return Some(at(&doc, root, format!("The root element is '{}', not 'config'.", root.tag_name().name())));
    }
    if !root.children().any(|c| c.is_element() && c.tag_name().name() == "moduleName") {
        return Some(at(&doc, root, "The element 'config' has no child element 'moduleName'.".into()));
    }
    root.descendants().filter(Node::is_element).find_map(|node| check(node).map(|message| at(&doc, node, message)))
}

fn check(node: Node) -> Option<String> {
    let name = node.tag_name().name();
    if let Some(known) = ELEMENTS.iter().find(|known| known.eq_ignore_ascii_case(name) && **known != name) {
        let parent = node.parent_element().map(|p| p.tag_name().name()).unwrap_or_default();
        return Some(format!(
            "The element '{parent}' has invalid child element '{name}'. List of possible elements expected: '{known}'."
        ));
    }
    if let Some((_, attributes)) = REQUIRED.iter().find(|(element, _)| *element == name)
        && let Some(missing) = attributes.iter().find(|a| node.attribute(**a).is_none())
    {
        return Some(format!("The required attribute '{missing}' of '{name}' is missing."));
    }
    match name {
        "installStep" if !has_child(node, "optionalFileGroups") => {
            return Some("The element 'installStep' has no child element 'optionalFileGroups'.".into());
        }
        "group" if !has_child(node, "plugins") => {
            return Some("The element 'group' has no child element 'plugins'.".into());
        }
        _ => {}
    }
    let allowed: Option<(&str, &[&str])> = match name {
        "group" => Some(("type", GROUP_TYPES)),
        "type" | "defaultType" => Some(("name", PLUGIN_TYPES)),
        "fileDependency" => Some(("state", FILE_STATES)),
        _ => None,
    };
    let mut checks: Vec<(&str, &[&str])> = allowed.into_iter().collect();
    checks.extend([("operator", OPERATORS), ("order", ORDERS), ("alwaysInstall", BOOLEANS), ("installIfUsable", BOOLEANS)]);
    for (attribute, values) in checks {
        if let Some(value) = node.attribute(attribute)
            && !values.contains(&value)
        {
            return Some(format!(
                "The '{attribute}' attribute of '{name}' is invalid - The value '{value}' is invalid according to its datatype."
            ));
        }
    }
    if matches!(name, "file" | "folder")
        && let Some(value) = node.attribute("priority")
        && value.trim().parse::<i64>().is_err()
    {
        return Some(format!(
            "The 'priority' attribute of '{name}' is invalid - The value '{value}' is invalid according to its datatype."
        ));
    }
    None
}

fn has_child(node: Node, name: &str) -> bool {
    node.children().any(|c| c.is_element() && c.tag_name().name() == name)
}

/// `message` with the line it is about, as .NET reports it.
fn at(doc: &Document, node: Node, message: String) -> String {
    let pos = doc.text_pos_at(node.range().start);
    format!("{message} Line {}, position {}.", pos.row, pos.col)
}

#[cfg(test)]
mod tests {
    use super::problem;

    const VALID: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="http://qconsulting.ca/fo3/ModConfig5.0.xsd">
  <moduleName>Valid</moduleName>
  <installSteps order="Explicit">
    <installStep name="Main">
      <optionalFileGroups order="Explicit">
        <group name="Core" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="A"><description>A</description>
              <files><file source="a.esp" destination="a.esp" priority="0" alwaysInstall="false"/></files>
              <typeDescriptor><type name="Recommended"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
  <conditionalFileInstalls><patterns><pattern>
    <dependencies operator="And"><fileDependency file="b.esp" state="Active"/><flagDependency flag="x" value=""/></dependencies>
    <files><folder source="b"/></files>
  </pattern></patterns></conditionalFileInstalls>
</config>"#;

    #[test]
    fn a_valid_script_passes() {
        assert_eq!(problem(VALID.as_bytes()), None);
        // Schema 1.0: groups at the top, no steps.
        let old = r#"<config><moduleName>Old</moduleName><optionalFileGroups><group name="G" type="SelectAny"><plugins><plugin name="P"><description/><typeDescriptor><type name="Optional"/></typeDescriptor></plugin></plugins></group></optionalFileGroups></config>"#;
        assert_eq!(problem(old.as_bytes()), None);
    }

    #[test]
    fn finds_what_the_schema_rejects() {
        let cases = [
            ("<config><moduleName>X</moduleName><requiredInstallFiles>", "Invalid XML"),
            ("<config><requiredInstallFiles/></config>", "'moduleName'"),
            ("<config><moduleName>X</moduleName><InstallSteps/></config>", "invalid child element 'InstallSteps'"),
            (r#"<config><moduleName>X</moduleName><requiredInstallFiles><file destination="a"/></requiredInstallFiles></config>"#, "'source'"),
            (r#"<config><moduleName>X</moduleName><installSteps><installStep name="S"><optionalFileGroups><group name="G" type="selectany"><plugins/></group></optionalFileGroups></installStep></installSteps></config>"#, "'selectany'"),
            (r#"<config><moduleName>X</moduleName><installSteps><installStep name="S"><optionalFileGroups><group name="G" type="SelectAny"/></optionalFileGroups></installStep></installSteps></config>"#, "'plugins'"),
            (r#"<config><moduleName>X</moduleName><requiredInstallFiles><file source="a" alwaysInstall="True"/></requiredInstallFiles></config>"#, "'True'"),
            (r#"<config><moduleName>X</moduleName><requiredInstallFiles><file source="a" priority="high"/></requiredInstallFiles></config>"#, "'high'"),
            (r#"<config><moduleName>X</moduleName><moduleDependencies operator="and"/></config>"#, "'and'"),
            ("<config><moduleName>Armor & Weapons</moduleName></config>", "Invalid XML"),
        ];
        for (xml, expected) in cases {
            let found = problem(xml.as_bytes()).unwrap_or_else(|| panic!("no problem found in {xml}"));
            assert!(found.contains(expected), "{found}");
            assert!(expected == "Invalid XML" || found.contains("Line "), "{found}");
        }
    }
}
