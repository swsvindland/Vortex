//! Installer tests on synthetic archives extracted into temp dirs.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::Result;
use tempfile::TempDir;

use super::FomodInstaller;
use super::decode;
use crate::install::pipeline::list_files;
use crate::install::{
    FomodChoices, FomodGroupChoice, FomodPluginChoice, FomodStepChoice, InstallContext, Installer, Instruction,
};

/// An extracted archive plus an (initially empty) game folder.
struct Fixture {
    extracted: TempDir,
    game: TempDir,
    files: Vec<String>,
}

impl Fixture {
    /// `entries` ending in `/` become empty folders; files contain their own path.
    fn new(config_path: &str, config: &[u8], entries: &[&str]) -> Self {
        let extracted = tempfile::tempdir().unwrap();
        write(extracted.path(), config_path, config);
        for entry in entries {
            if entry.ends_with('/') {
                fs::create_dir_all(extracted.path().join(entry)).unwrap();
            } else {
                write(extracted.path(), entry, entry.as_bytes());
            }
        }
        let files = list_files(extracted.path());
        Fixture { extracted, game: tempfile::tempdir().unwrap(), files }
    }

    fn with_game_file(self, path: &str) -> Self {
        write(self.game.path(), path, b"plugin");
        self
    }

    fn install(&self, choices: Option<&FomodChoices>) -> Result<Installed> {
        let ctx = InstallContext {
            game_id: "skyrimse",
            game_dir: self.game.path(),
            extracted: self.extracted.path(),
            archive_name: "test.7z",
            mod_name: "Test Mod",
            choices,
            unattended: true,
            prompt: None,
        };
        let installer = FomodInstaller;
        assert!(installer.test(&self.files, &ctx)?.supported, "FOMOD not detected in {:?}", self.files);
        Ok(Installed::from(installer.install(&self.files, &ctx)?))
    }
}

fn write(root: &Path, rel: &str, data: &[u8]) {
    let path = root.join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, data).unwrap();
}

/// Instructions split by kind.
#[derive(Debug, Default)]
struct Installed {
    /// destination → source
    copies: BTreeMap<String, String>,
    dirs: Vec<String>,
    warnings: Vec<String>,
    choices: FomodChoices,
}

impl From<Vec<Instruction>> for Installed {
    fn from(instructions: Vec<Instruction>) -> Self {
        let mut installed = Installed::default();
        for instruction in instructions {
            match instruction {
                Instruction::Copy { source, destination } => {
                    let previous = installed.copies.insert(destination.clone(), source);
                    assert!(previous.is_none(), "duplicate destination {destination}");
                }
                Instruction::MkDir { destination } => installed.dirs.push(destination),
                Instruction::Error { message, fatal } => {
                    assert!(!fatal, "fatal error: {message}");
                    installed.warnings.push(message);
                }
                Instruction::Attribute { key, value } => {
                    assert_eq!(key, "installerChoices");
                    installed.choices = serde_json::from_value(value).unwrap();
                }
                other => panic!("unexpected instruction {other:?}"),
            }
        }
        installed
    }
}

impl Installed {
    fn destinations(&self) -> Vec<&str> {
        self.copies.keys().map(String::as_str).collect()
    }

    fn source_of(&self, destination: &str) -> &str {
        self.copies.get(destination).unwrap_or_else(|| panic!("{destination} not installed: {:?}", self.copies))
    }

    /// Selected plugin names per (step, group).
    fn selected(&self, step: &str, group: &str) -> Vec<&str> {
        let step = self.choices.options.iter().find(|s| s.name == step).expect("step recorded");
        let group = step.groups.iter().find(|g| g.name == group).expect("group recorded");
        group.choices.iter().map(|c| c.name.as_str()).collect()
    }
}

fn utf16le_with_bom(text: &str) -> Vec<u8> {
    let mut bytes = vec![0xFF, 0xFE];
    bytes.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
    bytes
}

fn utf16be(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_be_bytes).collect()
}

/// (plugin name, idx)
type ChoiceSpec<'a> = (&'a str, i64);
/// (group name, choices)
type GroupSpec<'a> = (&'a str, &'a [ChoiceSpec<'a>]);
/// (step name, groups)
type StepSpec<'a> = (&'a str, &'a [GroupSpec<'a>]);

fn preset(steps: &[StepSpec]) -> FomodChoices {
    FomodChoices {
        kind: "fomod".to_string(),
        options: steps
            .iter()
            .map(|(step, groups)| FomodStepChoice {
                name: step.to_string(),
                groups: groups
                    .iter()
                    .map(|(group, choices)| FomodGroupChoice {
                        name: group.to_string(),
                        choices: choices
                            .iter()
                            .map(|(name, idx)| FomodPluginChoice { name: name.to_string(), idx: *idx })
                            .collect(),
                    })
                    .collect(),
            })
            .collect(),
    }
}

// ---------------------------------------------------------------- detection

#[test]
fn detects_module_config_in_any_case_and_wrapper_folder() {
    let ctx_dir = tempfile::tempdir().unwrap();
    let ctx = InstallContext {
        game_id: "skyrimse",
        game_dir: ctx_dir.path(),
        extracted: ctx_dir.path(),
        archive_name: "a.zip",
        mod_name: "a",
        choices: None,
        unattended: true,
        prompt: None,
    };
    let files: Vec<String> = [
        "Wrapper/",
        "Wrapper/Core/",
        "Wrapper/Core/a.esp",
        "Wrapper/FOMOD/",
        "Wrapper/FOMOD/images/",
        "Wrapper/FOMOD/images/a.png",
        "Wrapper/FOMOD/moduleconfig.XML",
    ]
    .map(String::from)
    .to_vec();
    let supported = FomodInstaller.test(&files, &ctx).unwrap();
    assert!(supported.supported);
    assert_eq!(supported.required_files, ["Wrapper/FOMOD/images/a.png", "Wrapper/FOMOD/moduleconfig.XML"]);

    let not_fomod: Vec<String> = ["fomod.txt", "notfomod/ModuleConfig.xml", "Data/a.esp"].map(String::from).to_vec();
    assert!(!FomodInstaller.test(&not_fomod, &ctx).unwrap().supported);

    // The shallowest script wins.
    let nested: Vec<String> = ["Extras/fomod/ModuleConfig.xml", "fomod/ModuleConfig.xml"].map(String::from).to_vec();
    let location = super::Location::find(&nested).unwrap();
    assert_eq!((location.config, location.root), ("fomod/ModuleConfig.xml", ""));
}

// ---------------------------------------------------------------- encodings

#[test]
fn utf16_le_bom_with_wrong_declaration_and_odd_casing() {
    // Declared UTF-8, stored as UTF-16 LE with BOM; element/attribute names
    // and enumeration values in the wrong case; backslash separators.
    let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
<Config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <ModuleName>Größe Mod</ModuleName>
  <RequiredInstallFiles>
    <File Source="Core\Größe.esp" Destination="Größe.esp"/>
    <FOLDER source="Core\Textures" destination="textures\größe"/>
  </RequiredInstallFiles>
  <InstallSteps Order="explicit">
    <InstallStep Name="Options">
      <OptionalFileGroups>
        <Group Name="Extras" Type="selectany">
          <Plugins>
            <Plugin Name="Patch">
              <Description>Ü</Description>
              <Files><File Source="Optional\Patch.esp"/></Files>
              <TypeDescriptor><Type Name="recommended"/></TypeDescriptor>
            </Plugin>
          </Plugins>
        </Group>
      </OptionalFileGroups>
    </InstallStep>
  </InstallSteps>
</Config>"#;
    let fixture = Fixture::new(
        "fomod/ModuleConfig.xml",
        &utf16le_with_bom(xml),
        &["Core/Größe.esp", "Core/Textures/a.dds", "Optional/Patch.esp"],
    );
    let installed = fixture.install(None).unwrap();
    assert_eq!(installed.destinations(), ["Größe.esp", "Optional/Patch.esp", "textures/größe/a.dds"]);
    assert_eq!(installed.source_of("textures/größe/a.dds"), "Core/Textures/a.dds");
    assert_eq!(installed.selected("Options", "Extras"), ["Patch"]);
    assert!(installed.warnings.is_empty(), "{:?}", installed.warnings);
}

#[test]
fn utf16_be_without_bom_and_utf8_with_bom() {
    let xml = r#"<?xml version="1.0" encoding="utf-16"?>
<config><requiredInstallFiles><file source="a.esp"/></requiredInstallFiles></config>"#;
    for bytes in [utf16be(xml), [&[0xEF, 0xBB, 0xBF][..], xml.as_bytes()].concat()] {
        let fixture = Fixture::new("fomod/ModuleConfig.xml", &bytes, &["a.esp"]);
        assert_eq!(fixture.install(None).unwrap().destinations(), ["a.esp"]);
    }
}

#[test]
fn decoding_falls_back_to_declared_legacy_encoding() {
    // "é" in Windows-1252 is not valid UTF-8.
    let mut bytes = br#"<?xml version="1.0" encoding="windows-1252"?><config><moduleName>Caf"#.to_vec();
    bytes.extend([0xE9]);
    bytes.extend(b"</moduleName></config>");
    assert!(decode::decode(&bytes).contains("Café"));
    // Leading whitespace and BOM characters before the declaration are dropped.
    assert_eq!(decode::strip_prolog("\u{feff}  <?xml version=\"1.0\"?><config/>"), "<config/>");
}

#[test]
fn repairs_stray_ampersands_and_reads_schema_1_layout() {
    // Schema 1.0: groups directly under <config>; "&" left unescaped.
    let xml = r#"<config>
  <moduleName>Armor & Weapons &amp; More</moduleName>
  <optionalFileGroups>
    <group name="Pick one" type="SelectExactlyOne">
      <plugins>
        <plugin name="Armor & Weapons"><description>A & B</description>
          <files><folder source="aw" destination=""/></files>
          <typeDescriptor><type name="Optional"/></typeDescriptor>
        </plugin>
      </plugins>
    </group>
  </optionalFileGroups>
</config>"#;
    let fixture = Fixture::new("fomod/ModuleConfig.xml", xml.as_bytes(), &["aw/x.esp"]);
    let installed = fixture.install(None).unwrap();
    assert_eq!(installed.destinations(), ["x.esp"]);
    assert_eq!(installed.selected("", "Pick one"), ["Armor & Weapons"]);
}

#[test]
fn malformed_xml_is_an_error() {
    let fixture = Fixture::new("fomod/ModuleConfig.xml", b"<config><requiredInstallFiles>", &["a.esp"]);
    let err = fixture.install(None).unwrap_err();
    assert!(format!("{err:#}").contains("ModuleConfig.xml"), "{err:#}");
}

// ---------------------------------------------------------------- files and folders

#[test]
fn wrapper_folder_makes_sources_relative_to_it() {
    let xml = r#"<config>
  <requiredInstallFiles>
    <folder source="Core" destination=""/>
    <file source="Docs/readme.txt" destination="docs/Mod Readme.txt"/>
  </requiredInstallFiles>
</config>"#;
    let fixture = Fixture::new(
        "My Mod v1.2/fomod/ModuleConfig.xml",
        xml.as_bytes(),
        &["My Mod v1.2/Core/plugin.esp", "My Mod v1.2/Core/scripts/a.pex", "My Mod v1.2/Docs/readme.txt"],
    );
    let installed = fixture.install(None).unwrap();
    assert_eq!(installed.destinations(), ["docs/Mod Readme.txt", "plugin.esp", "scripts/a.pex"]);
    assert_eq!(installed.source_of("scripts/a.pex"), "My Mod v1.2/Core/scripts/a.pex");
}

#[test]
fn folder_and_file_destinations() {
    let xml = r#"<config>
  <requiredInstallFiles>
    <folder source="00 Core" destination=""/>
    <folder source="textures"/>
    <folder source="Optional\Meshes\" destination="meshes\actors\"/>
    <folder source="Empty" destination="SKSE\Plugins\Empty"/>
    <file source="Docs\readme.txt"/>
    <file source="docs/README.TXT" destination="Readme - Mod.txt"/>
    <file source="Docs/readme.txt" destination="Info\"/>
    <file source="Docs/readme.txt" destination=""/>
    <file source="missing.esp"/>
  </requiredInstallFiles>
</config>"#;
    let fixture = Fixture::new(
        "fomod/ModuleConfig.xml",
        xml.as_bytes(),
        &[
            "00 Core/Plugin.esp",
            "00 Core/scripts/a.pex",
            "00 Core/EmptySub/",
            "textures/mod/a.dds",
            "Optional/Meshes/body.nif",
            "Empty/",
            "Docs/readme.txt",
        ],
    );
    let installed = fixture.install(None).unwrap();
    assert_eq!(
        installed.copies,
        [
            ("Plugin.esp", "00 Core/Plugin.esp"),
            ("scripts/a.pex", "00 Core/scripts/a.pex"),
            // A folder without destination keeps its path (schema: "same as the source").
            ("textures/mod/a.dds", "textures/mod/a.dds"),
            ("meshes/actors/body.nif", "Optional/Meshes/body.nif"),
            // A file without (or with an empty) destination keeps its path.
            ("Docs/readme.txt", "Docs/readme.txt"),
            // Source paths match case-insensitively.
            ("Readme - Mod.txt", "Docs/readme.txt"),
            // A destination ending in a separator is a folder.
            ("Info/readme.txt", "Docs/readme.txt"),
        ]
        .into_iter()
        .map(|(d, s)| (d.to_string(), s.to_string()))
        .collect::<BTreeMap<_, _>>()
    );
    let mut dirs = installed.dirs.clone();
    dirs.sort();
    assert_eq!(dirs, ["EmptySub", "SKSE/Plugins/Empty"]);
    assert_eq!(installed.warnings.len(), 1);
    assert!(installed.warnings[0].contains("missing.esp"));
}

#[test]
fn higher_priority_wins_and_later_wins_ties() {
    let xml = r#"<config>
  <requiredInstallFiles>
    <file source="high/a.esp" destination="a.esp" priority="5"/>
    <file source="low/a.esp" destination="a.esp" priority="1"/>
    <file source="upper/A.ESP" destination="A.ESP" priority="3"/>
    <file source="neg/x.txt" destination="x.txt" priority="-1"/>
    <folder source="tie1" destination=""/>
    <folder source="tie2" destination=""/>
  </requiredInstallFiles>
  <installSteps>
    <installStep name="Step">
      <optionalFileGroups>
        <group name="Group" type="SelectAll">
          <plugins>
            <plugin name="Plugin">
              <files><file source="plugin/a.esp" destination="a.esp" priority="4"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
</config>"#;
    let fixture = Fixture::new(
        "fomod/ModuleConfig.xml",
        xml.as_bytes(),
        &["high/a.esp", "low/a.esp", "upper/A.ESP", "plugin/a.esp", "neg/x.txt", "tie1/x.txt", "tie2/x.txt"],
    );
    let installed = fixture.install(None).unwrap();
    // Destinations differing only in case are the same file.
    assert_eq!(installed.destinations(), ["a.esp", "x.txt"]);
    assert_eq!(installed.source_of("a.esp"), "high/a.esp");
    assert_eq!(installed.source_of("x.txt"), "tie2/x.txt");
}

// ---------------------------------------------------------------- flags and conditions

const CONDITIONS_XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<config xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xsi:noNamespaceSchemaLocation="http://qconsulting.ca/fo3/ModConfig5.0.xsd">
  <moduleName>Body Mod</moduleName>
  <installSteps order="Explicit">
    <installStep name="Options">
      <optionalFileGroups order="Explicit">
        <group name="Body" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="CBBE">
              <description/>
              <conditionFlags><flag name="body">CBBE</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
            <plugin name="UNP">
              <description/>
              <conditionFlags><flag name="body">UNP</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
        <group name="Patches" type="SelectAny">
          <plugins order="Explicit">
            <plugin name="Dawnguard Patch">
              <description/>
              <files>
                <file source="patches/dg.esp" destination="dg.esp" installIfUsable="true"/>
              </files>
              <typeDescriptor>
                <dependencyType>
                  <defaultType name="NotUsable"/>
                  <patterns>
                    <pattern>
                      <dependencies><fileDependency file="Dawnguard.esm" state="Active"/></dependencies>
                      <type name="Optional"/>
                    </pattern>
                  </patterns>
                </dependencyType>
              </typeDescriptor>
            </plugin>
            <plugin name="Hearthfire Patch">
              <description/>
              <files>
                <file source="patches/hf.esp" destination="hf.esp" installIfUsable="true"/>
                <file source="patches/hf-readme.txt" destination="hf-readme.txt" alwaysInstall="true"/>
              </files>
              <typeDescriptor>
                <dependencyType>
                  <defaultType name="Optional"/>
                  <patterns>
                    <pattern>
                      <dependencies operator="And"><fileDependency file="HearthFires.esm" state="Missing"/></dependencies>
                      <type name="NotUsable"/>
                    </pattern>
                  </patterns>
                </dependencyType>
              </typeDescriptor>
            </plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
  <conditionalFileInstalls>
    <patterns>
      <pattern>
        <dependencies operator="And"><flagDependency flag="body" value="CBBE"/></dependencies>
        <files><folder source="cbbe" destination="meshes"/></files>
      </pattern>
      <pattern>
        <dependencies operator="Or">
          <flagDependency flag="body" value="UNP"/>
          <fileDependency file="Nonexistent.esp" state="Active"/>
        </dependencies>
        <files><folder source="unp" destination="meshes"/></files>
      </pattern>
      <pattern>
        <dependencies operator="And">
          <flagDependency flag="body" value="CBBE"/>
          <dependencies operator="Or">
            <fileDependency file="data\dawnguard.esm" state="Active"/>
            <fileDependency file="DAWNGUARD.ESM" state="Active"/>
          </dependencies>
          <gameDependency version="1.5.97"/>
        </dependencies>
        <files><file source="dg-cbbe.esp" destination="dg-cbbe.esp"/></files>
      </pattern>
      <pattern>
        <dependencies><flagDependency flag="neverSet" value=""/></dependencies>
        <files><file source="unset.txt" destination="unset.txt"/></files>
      </pattern>
      <pattern>
        <dependencies><flagDependency flag="body" value="cbbe"/></dependencies>
        <files><file source="wrong-case.txt" destination="wrong-case.txt"/></files>
      </pattern>
    </patterns>
  </conditionalFileInstalls>
</config>"#;

const CONDITIONS_FILES: &[&str] = &[
    "patches/dg.esp",
    "patches/hf.esp",
    "patches/hf-readme.txt",
    "cbbe/body.nif",
    "unp/body.nif",
    "dg-cbbe.esp",
    "unset.txt",
    "wrong-case.txt",
];

#[test]
fn flags_drive_conditional_installs_and_plugin_types() {
    let fixture = Fixture::new("fomod/ModuleConfig.xml", CONDITIONS_XML.as_bytes(), CONDITIONS_FILES)
        .with_game_file("Data/Dawnguard.esm");
    let installed = fixture.install(None).unwrap();
    // Defaults: the first usable plugin of the SelectExactlyOne group; nothing
    // in the SelectAny group (no Required/Recommended plugins).
    assert_eq!(installed.selected("Options", "Body"), ["CBBE"]);
    assert!(installed.selected("Options", "Patches").is_empty());
    assert_eq!(installed.source_of("meshes/body.nif"), "cbbe/body.nif");
    assert_eq!(
        installed.destinations(),
        [
            "dg-cbbe.esp",   // nested And/Or + gameDependency, Dawnguard present
            "dg.esp",        // installIfUsable: Dawnguard present makes the patch usable
            "hf-readme.txt", // alwaysInstall, even though the plugin is NotUsable
            "meshes/body.nif",
            "unset.txt", // value "" matches a flag that was never set
        ]
    );

    // Choosing UNP switches the conditional folder. Without Dawnguard the
    // patch is unusable, but a recorded choice of it is installed anyway, as
    // upstream's executor forces recorded options usable: during a collection
    // install the curator's plugins aren't all there yet.
    let fixture = Fixture::new("fomod/ModuleConfig.xml", CONDITIONS_XML.as_bytes(), CONDITIONS_FILES)
        .with_game_file("Data/HearthFires.esm");
    let choices = preset(&[(
        "Options",
        &[("Body", &[("UNP", 1)][..]), ("Patches", &[("Dawnguard Patch", 0), ("Hearthfire Patch", 1)][..])][..],
    )]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.selected("Options", "Patches"), ["Dawnguard Patch", "Hearthfire Patch"]);
    assert_eq!(installed.source_of("meshes/body.nif"), "unp/body.nif");
    assert_eq!(installed.destinations(), ["dg.esp", "hf-readme.txt", "hf.esp", "meshes/body.nif", "unset.txt"]);
    assert!(installed.warnings.is_empty(), "{:?}", installed.warnings);
}

#[test]
fn replay_keeps_every_recorded_choice_and_skips_recommended_defaults() {
    // Upstream's headless executor: recorded choices aren't held to the
    // group's limit, Recommended options aren't added while replaying, and
    // an empty SelectExactlyOne group gets its first option.
    let fixture = Fixture::new("fomod/ModuleConfig.xml", REPLAY_XML.as_bytes(), REPLAY_FILES);
    let choices = preset(&[("Main", &[("Body Type", &[("CBBE", 0), ("UNP Special", 1)][..])][..])]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.selected("Main", "Body Type"), ["CBBE", "UNP Special"]);
    assert!(installed.selected("Main", "Color").is_empty());
    assert_eq!(installed.selected("Main", "Core Files"), ["Scripts"]);
    // The second "Main" step wasn't recorded: its Recommended "Extra B" stays out.
    assert!(!installed.copies.contains_key("extra/b.esp"));

    let choices = preset(&[("Main", &[("Color", &[("Blue", 1)][..])][..])]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.selected("Main", "Body Type"), ["CBBE"], "first option of an empty SelectExactlyOne");
}

// ---------------------------------------------------------------- choice replay

const REPLAY_XML: &str = r#"<config>
  <moduleName>Replay</moduleName>
  <requiredInstallFiles><file source="core.esp"/></requiredInstallFiles>
  <installSteps order="Explicit">
    <installStep name="Main">
      <optionalFileGroups order="Explicit">
        <group name="Body Type" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="CBBE"><description/><files><file source="body/cbbe.esp"/></files>
              <typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
            <plugin name="UNP Special"><description/><files><file source="body/unp.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
        <group name="Color" type="SelectAny">
          <plugins order="Explicit">
            <plugin name="Red"><description/><files><file source="color/red1.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="Blue"><description/><files><file source="color/blue.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="Red"><description/><files><file source="color/red2.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
        <group name="Core Files" type="SelectAny">
          <plugins order="Explicit">
            <plugin name="Scripts"><description/><files><file source="scripts.esp"/></files>
              <typeDescriptor><type name="Required"/></typeDescriptor></plugin>
            <plugin name="Docs"><description/><files><file source="docs.txt"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Main">
      <optionalFileGroups>
        <group name="Extras" type="SelectAny">
          <plugins>
            <plugin name="Extra A"><description/><files><file source="extra/a.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="Extra B"><description/><files><file source="extra/b.esp"/></files>
              <typeDescriptor><type name="Recommended"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
</config>"#;

const REPLAY_FILES: &[&str] = &[
    "core.esp",
    "body/cbbe.esp",
    "body/unp.esp",
    "color/red1.esp",
    "color/blue.esp",
    "color/red2.esp",
    "scripts.esp",
    "docs.txt",
    "extra/a.esp",
    "extra/b.esp",
];

#[test]
fn replays_choices_by_name_case_insensitively_with_duplicates() {
    let fixture = Fixture::new("fomod/ModuleConfig.xml", REPLAY_XML.as_bytes(), REPLAY_FILES);
    let choices = preset(&[
        ("Step That No Longer Exists", &[("Whatever", &[("Thing", 0)][..])][..]),
        (
            "  main ",
            &[
                // The name wins over a wrong index.
                ("BODY TYPE", &[(" unp special ", 7)][..]),
                // Two plugins called "Red": the recorded index says which one.
                ("color", &[("red", 2)][..]),
                // The Required plugin is not recorded but still selected.
                ("Core Files", &[][..]),
                ("Group That No Longer Exists", &[("Docs", 1)][..]),
            ][..],
        ),
        // The second step called "Main" pairs with the second recorded one.
        ("MAIN", &[("Extras", &[("Extra A", 0)][..])][..]),
    ]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.destinations(), ["body/unp.esp", "color/red2.esp", "core.esp", "extra/a.esp", "scripts.esp"]);
    assert!(installed.warnings.is_empty(), "{:?}", installed.warnings);
}

#[test]
fn falls_back_to_recorded_index_when_names_do_not_match() {
    let fixture = Fixture::new("fomod/ModuleConfig.xml", REPLAY_XML.as_bytes(), REPLAY_FILES);
    let choices = preset(&[(
        "Main",
        &[
            // Renamed since the collection was made: the index still points at it.
            ("Body Type", &[("UNP (old name)", 1)][..]),
            // Neither name nor index exist: ignored with a warning.
            ("Color", &[("Green", 9)][..]),
        ][..],
    )]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.selected("Main", "Body Type"), ["UNP Special"]);
    assert!(installed.selected("Main", "Color").is_empty());
    assert_eq!(installed.warnings.len(), 1, "{:?}", installed.warnings);
    assert!(installed.warnings[0].contains("Green"));
    // The second "Main" step has no recorded choices: while replaying,
    // upstream applies no defaults there (Recommended "Extra B" stays out).
    assert!(!installed.copies.contains_key("extra/b.esp"));
    assert!(!installed.copies.contains_key("extra/a.esp"));
}

#[test]
fn recorded_choices_round_trip() {
    let fixture = Fixture::new("fomod/ModuleConfig.xml", REPLAY_XML.as_bytes(), REPLAY_FILES);
    let choices = preset(&[("Main", &[("Body Type", &[("UNP Special", 1)][..]), ("Color", &[("Red", 0)][..])][..])]);
    let first = fixture.install(Some(&choices)).unwrap();
    let second = fixture.install(Some(&first.choices)).unwrap();
    assert_eq!(first.copies, second.copies);
    assert_eq!(first.choices, second.choices);
    assert_eq!(first.choices.kind, "fomod");
    assert_eq!(first.choices.options[0].groups[1].choices, [FomodPluginChoice { name: "Red".to_string(), idx: 0 }]);
}

// ---------------------------------------------------------------- defaults and ordering

#[test]
fn default_selection_and_ordering() {
    let plugin = |name: &str, kind: &str| {
        format!(
            r#"<plugin name="{name}"><description/><files><file source="{name}.esp"/></files>
               <typeDescriptor><type name="{kind}"/></typeDescriptor></plugin>"#
        )
    };
    let group = |name: &str, kind: &str, order: &str, plugins: &[String]| {
        format!(r#"<group name="{name}" type="{kind}"><plugins{order}>{}</plugins></group>"#, plugins.concat())
    };
    let xml = format!(
        r#"<config><installSteps>
             <installStep name="B Step"><optionalFileGroups>{}</optionalFileGroups></installStep>
             <installStep name="a step"><optionalFileGroups order="Explicit">{}{}{}{}{}</optionalFileGroups></installStep>
           </installSteps></config>"#,
        group("All", "SelectAll", "", &[plugin("all1", "Optional"), plugin("all2", "NotUsable")]),
        group(
            "Exactly",
            "SelectExactlyOne",
            r#" order="Explicit""#,
            &[plugin("ex1", "NotUsable"), plugin("ex2", "Optional"), plugin("ex3", "Optional")]
        ),
        group(
            "ExactlyRec",
            "SelectExactlyOne",
            r#" order="Descending""#,
            &[plugin("rec-a", "Optional"), plugin("rec-b", "Recommended"), plugin("rec-c", "Optional")]
        ),
        group("AtMost", "SelectAtMostOne", "", &[plugin("most1", "Optional"), plugin("most2", "Optional")]),
        group("AtLeast", "SelectAtLeastOne", "", &[plugin("least2", "Optional"), plugin("least1", "Optional")]),
        group(
            "Any",
            "SelectAny",
            "",
            &[plugin("any1", "Optional"), plugin("any2", "Required"), plugin("any3", "Recommended")]
        ),
    );
    let files: Vec<String> = [
        "all1", "all2", "ex1", "ex2", "ex3", "rec-a", "rec-b", "rec-c", "most1", "most2", "least1", "least2", "any1",
        "any2", "any3",
    ]
    .iter()
    .map(|n| format!("{n}.esp"))
    .collect();
    let files: Vec<&str> = files.iter().map(String::as_str).collect();
    let fixture = Fixture::new("fomod/ModuleConfig.xml", xml.as_bytes(), &files);
    let installed = fixture.install(None).unwrap();

    // Steps without `order` are sorted ascending (the schema default).
    let steps: Vec<&str> = installed.choices.options.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(steps, ["a step", "B Step"]);
    assert_eq!(installed.selected("B Step", "All"), ["all1"]);
    assert_eq!(installed.selected("a step", "Exactly"), ["ex2"]);
    assert_eq!(installed.selected("a step", "ExactlyRec"), ["rec-b"]);
    assert!(installed.selected("a step", "AtMost").is_empty());
    // Plugins without `order` are sorted too, so "least1" comes first.
    assert_eq!(installed.selected("a step", "AtLeast"), ["least1"]);
    assert_eq!(installed.selected("a step", "Any"), ["any2", "any3"]);
    // Recorded indices refer to the displayed (sorted) order.
    let descending = &installed.choices.options[0].groups[1];
    assert_eq!(descending.choices, [FomodPluginChoice { name: "rec-b".to_string(), idx: 1 }]);
    assert_eq!(installed.destinations(), ["all1.esp", "any2.esp", "any3.esp", "ex2.esp", "least1.esp", "rec-b.esp"]);
}

// ---------------------------------------------------------------- step visibility

#[test]
fn hidden_steps_install_nothing_even_when_recorded() {
    let xml = r#"<config>
  <installSteps order="Explicit">
    <installStep name="Mode">
      <optionalFileGroups>
        <group name="Mode" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="Full"><description/>
              <conditionFlags><flag name="mode">full</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="Lite"><description/>
              <conditionFlags><flag name="mode">lite</flag></conditionFlags>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Full Options">
      <visible><flagDependency flag="mode" value="full"/></visible>
      <optionalFileGroups>
        <group name="Extras" type="SelectAll">
          <plugins>
            <plugin name="Full Extra"><description/>
              <files>
                <file source="full/extra.esp" destination="extra.esp"/>
                <file source="full/always.txt" destination="always.txt" alwaysInstall="true"/>
              </files>
              <typeDescriptor><type name="Required"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Lite Options">
      <visible><dependencies operator="Or">
        <flagDependency flag="mode" value="lite"/>
        <flagDependency flag="mode" value="minimal"/>
      </dependencies></visible>
      <optionalFileGroups>
        <group name="Extras" type="SelectAny">
          <plugins>
            <plugin name="Lite Extra"><description/>
              <files><file source="lite/extra.esp" destination="extra.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
</config>"#;
    let fixture = Fixture::new(
        "fomod/ModuleConfig.xml",
        xml.as_bytes(),
        &["full/extra.esp", "full/always.txt", "lite/extra.esp"],
    );
    let choices = preset(&[
        ("Mode", &[("Mode", &[("Lite", 1)][..])][..]),
        ("Full Options", &[("Extras", &[("Full Extra", 0)][..])][..]),
        ("Lite Options", &[("Extras", &[("Lite Extra", 0)][..])][..]),
    ]);
    let installed = fixture.install(Some(&choices)).unwrap();
    assert_eq!(installed.destinations(), ["extra.esp"]);
    assert_eq!(installed.source_of("extra.esp"), "lite/extra.esp");
    // The hidden step is recorded without groups, the visible ones with their choices.
    let full = installed.choices.options.iter().find(|s| s.name == "Full Options").unwrap();
    assert!(full.groups.is_empty());
    assert_eq!(installed.selected("Lite Options", "Extras"), ["Lite Extra"]);

    // Defaults pick "Full" (first plugin): the full step shows, the lite one hides.
    let installed = fixture.install(None).unwrap();
    assert_eq!(installed.destinations(), ["always.txt", "extra.esp"]);
    assert_eq!(installed.source_of("extra.esp"), "full/extra.esp");
}

// ---------------------------------------------------------------- dialog

use std::sync::Mutex;

use super::{Advance, FomodDialog, Pick};
use crate::install::{Cancelled, FomodPrompt};

/// Answers the dialog with a script, as a user would by clicking.
struct Scripted<F> {
    answer: F,
    asked: Mutex<Vec<String>>,
}

impl<F: Fn(&mut FomodDialog) -> bool + Send + Sync> Scripted<F> {
    fn new(answer: F) -> Self {
        Scripted { answer, asked: Mutex::new(Vec::new()) }
    }
}

impl<F: Fn(&mut FomodDialog) -> bool + Send + Sync> FomodPrompt for Scripted<F> {
    fn ask(&self, mod_name: &str, mut dialog: FomodDialog) -> Option<FomodChoices> {
        self.asked.lock().unwrap().push(mod_name.to_string());
        (self.answer)(&mut dialog).then(|| dialog.choices())
    }
}

impl Fixture {
    fn install_asking(&self, choices: Option<&FomodChoices>, unattended: bool, prompt: &dyn FomodPrompt) -> Result<Installed> {
        let ctx = InstallContext {
            game_id: "skyrimse",
            game_dir: self.game.path(),
            extracted: self.extracted.path(),
            archive_name: "test.7z",
            mod_name: "Test Mod",
            choices,
            unattended,
            prompt: Some(prompt),
        };
        Ok(Installed::from(FomodInstaller.install(&self.files, &ctx)?))
    }
}

const DIALOG_XML: &str = r#"<config>
  <moduleName>Dialog Test</moduleName>
  <moduleImage path="fomod\images\cover.png"/>
  <installSteps order="Explicit">
    <installStep name="Main">
      <optionalFileGroups order="Explicit">
        <group name="Core" type="SelectExactlyOne">
          <plugins order="Explicit">
            <plugin name="Full">
              <description>
                Everything.
                Recommended.
              </description>
              <image path="fomod/images/full.png"/>
              <conditionFlags><flag name="full">On</flag></conditionFlags>
              <files><file source="full/core.esp" destination="core.esp"/></files>
              <typeDescriptor><type name="Recommended"/></typeDescriptor>
            </plugin>
            <plugin name="Lite"><description>Less.</description>
              <files><file source="lite/core.esp" destination="core.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor>
            </plugin>
          </plugins>
        </group>
        <group name="Patches" type="SelectAtMostOne">
          <plugins order="Explicit">
            <plugin name="Patch A"><description/>
              <files><file source="patches/a.esp" destination="a.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="Patch B"><description/>
              <files><file source="patches/b.esp" destination="b.esp"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
    <installStep name="Full Options">
      <visible><flagDependency flag="full" value="On"/></visible>
      <optionalFileGroups order="Explicit">
        <group name="Textures" type="SelectAtLeastOne">
          <plugins order="Explicit">
            <plugin name="2K"><description/>
              <files><file source="tex/2k.txt" destination="2k.txt"/></files>
              <typeDescriptor><type name="Required"/></typeDescriptor></plugin>
            <plugin name="4K"><description/>
              <files><file source="tex/4k.txt" destination="4k.txt"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
            <plugin name="8K"><description/>
              <files><file source="tex/8k.txt" destination="8k.txt"/></files>
              <typeDescriptor><dependencyType><defaultType name="NotUsable"/><patterns>
                <pattern><dependencies><fileDependency file="Big GPU.esp" state="Active"/></dependencies><type name="Optional"/></pattern>
              </patterns></dependencyType></typeDescriptor></plugin>
          </plugins>
        </group>
        <group name="Extras" type="SelectAtLeastOne">
          <plugins order="Explicit">
            <plugin name="Grass"><description/>
              <files><file source="extras/grass.txt" destination="grass.txt"/></files>
              <typeDescriptor><type name="Optional"/></typeDescriptor></plugin>
          </plugins>
        </group>
      </optionalFileGroups>
    </installStep>
  </installSteps>
  <conditionalFileInstalls><patterns>
    <pattern><dependencies><flagDependency flag="full" value="On"/></dependencies>
      <files><file source="full/readme.txt" destination="readme.txt"/></files></pattern>
  </patterns></conditionalFileInstalls>
</config>"#;

fn dialog_fixture() -> Fixture {
    Fixture::new(
        "fomod/ModuleConfig.xml",
        DIALOG_XML.as_bytes(),
        &[
            "fomod/images/cover.png",
            "fomod/images/full.png",
            "full/core.esp",
            "full/readme.txt",
            "lite/core.esp",
            "patches/a.esp",
            "patches/b.esp",
            "tex/2k.txt",
            "tex/4k.txt",
            "tex/8k.txt",
            "extras/grass.txt",
        ],
    )
}

#[test]
fn the_dialog_starts_with_the_defaults_and_installs_what_was_picked() {
    let fixture = dialog_fixture();
    let root = fixture.extracted.path().to_path_buf();
    let prompt = Scripted::new(move |dialog| {
        let view = dialog.view();
        assert_eq!((view.module_name.as_str(), view.step_name.as_str()), ("Dialog Test", "Main"));
        assert_eq!(view.module_image, Some(root.join("fomod").join("images").join("cover.png")));
        assert_eq!((view.step, view.last, view.previous.as_deref(), view.next.as_deref()), (0, 1, None, Some("Full Options")));
        let core = &view.groups[0];
        assert_eq!(core.pick, Pick::ExactlyOne);
        assert!(core.options[0].selected && !core.options[1].selected, "the Recommended option is preselected");
        assert_eq!(core.options[0].description, "Everything.\nRecommended.");
        assert_eq!(core.options[0].image, Some(root.join("fomod").join("images").join("full.png")));
        let patches = &view.groups[1];
        assert_eq!(patches.pick, Pick::AtMostOne);
        assert!(patches.options.iter().all(|o| !o.selected) && patches.problem.is_none());

        // Lite: the "full" flag goes, so the next step won't show.
        dialog.select(0, 1);
        dialog.select(1, 1);
        let view = dialog.view();
        assert!(view.groups[0].options[1].selected && !view.groups[0].options[0].selected);
        assert_eq!(view.next, None, "Finish");
        // "None" clears an at-most-one group.
        dialog.select_none(1);
        dialog.select(1, 0);
        dialog.advance() == Advance::Finished
    });
    let installed = fixture.install_asking(None, false, &prompt).unwrap();
    assert_eq!(*prompt.asked.lock().unwrap(), ["Test Mod"]);
    assert_eq!(installed.destinations(), ["a.esp", "core.esp"]);
    assert_eq!(installed.source_of("core.esp"), "lite/core.esp");
    assert_eq!(installed.selected("Main", "Core"), ["Lite"]);
    let hidden = installed.choices.options.iter().find(|s| s.name == "Full Options").unwrap();
    assert!(hidden.groups.is_empty());
}

#[test]
fn steps_follow_flags_and_going_back_keeps_choices() {
    let fixture = dialog_fixture();
    let prompt = Scripted::new(|dialog| {
        assert_eq!(dialog.advance(), Advance::Moved);
        let view = dialog.view();
        assert_eq!((view.step_name.as_str(), view.previous.as_deref(), view.next.as_deref()), ("Full Options", Some("Main"), None));
        let textures = &view.groups[0];
        assert!(textures.options[0].selected && textures.options[0].locked, "Required");
        assert!(textures.options[2].unusable && textures.options[2].locked && !textures.options[2].selected);
        // The rule of an at-least-one group blocks Finish when it is broken.
        dialog.select(1, 0);
        assert_eq!(dialog.view().groups[1].problem, Some("Select at least one"));
        assert_eq!(dialog.advance(), Advance::Blocked);
        dialog.select(1, 0);
        // Locked options don't change.
        dialog.select(0, 0);
        dialog.select(0, 2);
        dialog.select(0, 1);
        let view = dialog.view();
        assert_eq!(view.groups[0].options.iter().map(|o| o.selected).collect::<Vec<_>>(), [true, true, false]);

        dialog.back();
        assert_eq!(dialog.view().step_name, "Main");
        assert!(dialog.view().groups[0].options[0].selected);
        assert_eq!(dialog.advance(), Advance::Moved);
        assert!(dialog.view().groups[0].options[1].selected, "4K is still picked");
        dialog.advance() == Advance::Finished
    });
    let installed = fixture.install_asking(None, false, &prompt).unwrap();
    assert_eq!(installed.destinations(), ["2k.txt", "4k.txt", "core.esp", "grass.txt", "readme.txt"]);
    assert_eq!(installed.selected("Full Options", "Textures"), ["2K", "4K"]);
}

#[test]
fn cancelling_the_dialog_cancels_the_install() {
    let fixture = dialog_fixture();
    let prompt = Scripted::new(|_| false);
    let error = fixture.install_asking(None, false, &prompt).unwrap_err();
    assert!(Cancelled::caused(&error), "{error:#}");
}

#[test]
fn recorded_choices_preselect_or_skip_the_dialog() {
    let fixture = dialog_fixture();
    let choices = preset(&[("Main", &[("Core", &[("Lite", 1)][..]), ("Patches", &[("Patch B", 1)][..])][..])]);

    // A collection with choices: no dialog.
    let prompt = Scripted::new(|_| panic!("the dialog showed"));
    let installed = fixture.install_asking(Some(&choices), true, &prompt).unwrap();
    assert_eq!(installed.destinations(), ["b.esp", "core.esp"]);

    // A collection member without choices asks, as upstream's does.
    let prompt = Scripted::new(|dialog| dialog.advance() == Advance::Moved && dialog.advance() == Advance::Finished);
    fixture.install_asking(None, true, &prompt).unwrap();
    assert_eq!(prompt.asked.lock().unwrap().len(), 1);

    // Attended with choices (a reinstall): they are preselected and marked.
    let prompt = Scripted::new(|dialog| {
        let view = dialog.view();
        assert!(view.groups[0].options[1].selected && view.groups[0].options[1].preset);
        assert!(!view.groups[0].options[0].preset);
        assert!(view.groups[1].options[1].selected && view.groups[1].options[1].preset);
        dialog.advance() == Advance::Finished
    });
    let installed = fixture.install_asking(Some(&choices), false, &prompt).unwrap();
    assert_eq!(installed.destinations(), ["b.esp", "core.esp"]);
}

#[test]
fn a_script_without_steps_installs_without_asking() {
    let xml = r#"<config><moduleName>Plain</moduleName>
      <requiredInstallFiles><file source="a.esp"/></requiredInstallFiles></config>"#;
    let fixture = Fixture::new("fomod/ModuleConfig.xml", xml.as_bytes(), &["a.esp"]);
    let prompt = Scripted::new(|_| panic!("the dialog showed"));
    let installed = fixture.install_asking(None, false, &prompt).unwrap();
    assert_eq!(installed.destinations(), ["a.esp"]);
}
/// Answers questions with one button, finishes dialogs as they come, and
/// counts what happened.
struct Answering {
    button: Option<&'static str>,
    questions: Mutex<Vec<crate::install::Question>>,
    events: Mutex<Vec<&'static str>>,
}

impl Answering {
    fn new(button: Option<&'static str>) -> Self {
        Answering { button, questions: Mutex::new(Vec::new()), events: Mutex::new(Vec::new()) }
    }
}

impl FomodPrompt for Answering {
    fn ask(&self, _: &str, mut dialog: FomodDialog) -> Option<FomodChoices> {
        self.events.lock().unwrap().push("dialog");
        while dialog.advance() == Advance::Moved {}
        Some(dialog.choices())
    }
    fn question(&self, _: &str, question: crate::install::Question) -> Option<usize> {
        let index = self.button.and_then(|b| question.buttons.iter().position(|x| x == b));
        self.questions.lock().unwrap().push(question);
        index
    }
    fn before_dialog(&self) {
        self.events.lock().unwrap().push("before");
    }
}

#[test]
fn invalid_fomods_ask_to_cancel_or_ignore() {
    // No moduleName: the schema rejects it, the lenient parser doesn't.
    let xml = r#"<config><requiredInstallFiles><file source="a.esp"/></requiredInstallFiles></config>"#;
    let fixture = Fixture::new("fomod/ModuleConfig.xml", xml.as_bytes(), &["a.esp"]);

    let cancel = Answering::new(Some("Cancel"));
    let error = fixture.install_asking(None, false, &cancel).unwrap_err();
    assert!(format!("{error:#}").contains("'moduleName'"), "{error:#}");
    let asked = cancel.questions.lock().unwrap().pop().unwrap();
    assert_eq!(asked.title, "Invalid fomod");
    assert_eq!(asked.buttons, ["Cancel", "Ignore"]);
    assert!(asked.text.starts_with("This fomod failed validation."));
    assert!(asked.message.as_deref().is_some_and(|m| m.contains("'moduleName'")));

    let ignore = Answering::new(Some("Ignore"));
    assert_eq!(fixture.install_asking(None, false, &ignore).unwrap().destinations(), ["a.esp"]);
    // Validation is asked about in collections too, as upstream.
    assert_eq!(fixture.install_asking(None, true, &ignore).unwrap().destinations(), ["a.esp"]);
    assert_eq!(ignore.questions.lock().unwrap().len(), 2);
    // Nobody to ask: installed, as before.
    assert_eq!(fixture.install(None).unwrap().destinations(), ["a.esp"]);

    // A valid script asks nothing.
    let fixture = dialog_fixture();
    let prompt = Answering::new(None);
    fixture.install_asking(None, false, &prompt).unwrap();
    assert!(prompt.questions.lock().unwrap().is_empty());
}

#[test]
fn the_deploy_hook_runs_before_the_dialog_only() {
    let fixture = dialog_fixture();
    let prompt = Answering::new(None);
    fixture.install_asking(None, true, &prompt).unwrap();
    assert_eq!(*prompt.events.lock().unwrap(), ["before", "dialog"]);

    // With recorded choices in a collection there is no dialog to wait for.
    let choices = preset(&[("Main", &[("Core", &[("Lite", 1)][..])][..])]);
    let prompt = Answering::new(None);
    fixture.install_asking(Some(&choices), true, &prompt).unwrap();
    assert!(prompt.events.lock().unwrap().is_empty());
}
