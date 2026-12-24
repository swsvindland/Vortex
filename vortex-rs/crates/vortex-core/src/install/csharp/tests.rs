//! The scripts here are written for these tests; none comes from a mod.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;

use super::run::{Game, Job, Loader, Stop, run};
use crate::install::fomod::{Advance, FomodDialog, FomodView, Pick};
use crate::install::{FomodChoices, FomodPrompt, Instruction, Question};

/// Someone at the app: clicks the given buttons, picks the given options,
/// and remembers what was shown.
#[derive(Default)]
struct User {
    clicks: Mutex<VecDeque<&'static str>>,
    picks: Mutex<VecDeque<Vec<usize>>>,
    questions: Mutex<Vec<Question>>,
    lists: Mutex<Vec<FomodView>>,
    deploys: Mutex<usize>,
    gone: bool,
}

impl User {
    fn new(clicks: &[&'static str], picks: &[&[usize]]) -> Self {
        User {
            clicks: Mutex::new(clicks.iter().copied().collect()),
            picks: Mutex::new(picks.iter().map(|p| p.to_vec()).collect()),
            ..User::default()
        }
    }
    fn texts(&self) -> Vec<String> {
        self.questions.lock().unwrap().iter().map(|q| q.text.clone()).collect()
    }
}

impl FomodPrompt for User {
    fn ask(&self, _: &str, mut dialog: FomodDialog) -> Option<FomodChoices> {
        self.lists.lock().unwrap().push(dialog.view());
        for option in self.picks.lock().unwrap().pop_front()? {
            dialog.select(0, option);
        }
        assert_eq!(dialog.advance(), Advance::Finished);
        Some(dialog.choices())
    }
    fn question(&self, _: &str, question: Question) -> Option<usize> {
        let click = match question.buttons.as_slice() {
            [only] => Some(only.clone()),
            _ => self.clicks.lock().unwrap().pop_front().map(String::from),
        };
        let index = click.and_then(|c| question.buttons.iter().position(|b| *b == c));
        self.questions.lock().unwrap().push(question);
        index
    }
    fn before_dialog(&self) {
        *self.deploys.lock().unwrap() += 1;
    }
    fn stopped(&self) -> bool {
        self.gone
    }
}

/// New Vegas 1.4.0.525 with NVSE and three plugins, one of them off.
struct Vegas;

impl Game for Vegas {
    fn version(&self) -> Option<String> {
        Some("1.4.0.525".into())
    }
    fn loader(&self, extender: &str) -> Loader {
        match extender {
            "nvse" => Loader::Version("5.1.0.4".into()),
            _ => Loader::Missing,
        }
    }
    fn extender_present(&self) -> bool {
        true
    }
    fn plugins(&self) -> anyhow::Result<Vec<(String, bool)>> {
        Ok(vec![("FalloutNV.esm".into(), true), ("YUP.esm".into(), true), ("Off.esp".into(), false)])
    }
}

const FILES: &[&str] = &[
    "Data/",
    "Data/main.esp",
    "Readme.txt",
    "fomod/",
    "fomod/images/hd.png",
    "fomod/script.cs",
    "options/",
    "options/HD Textures/rock.dds",
    "options/patch.esp",
];

fn play(source: &[u8], files: &[&str], root: &str, prompt: Option<&dyn FomodPrompt>) -> Result<Vec<Instruction>, Stop> {
    let files: Vec<String> = files.iter().map(|f| f.to_string()).collect();
    run(source, &Job { files: &files, root, extracted: Path::new("/nowhere"), mod_name: "My Mod", prompt, game: &Vegas })
}

/// A whole script around the members of its class.
fn class(members: &str) -> String {
    format!(
        "using System;\r\nusing System.Collections.Generic;\r\nusing System.Windows.Forms;\r\nusing fomm.Scripting;\r\n\r\n\
         class Script : FalloutNewVegasBaseScript {{\r\n{members}\r\n}}\r\n"
    )
}

/// A script whose `OnActivate` is `body`.
fn script(body: &str) -> String {
    class(&format!("  public static bool OnActivate() {{\n{body}\n  }}"))
}

fn installs(body: &str, user: &User) -> Vec<Instruction> {
    match play(script(body).as_bytes(), FILES, "", Some(user)) {
        Ok(out) => out,
        Err(stop) => panic!("{stop:?}\n{body}"),
    }
}

/// Why `source` doesn't run. Nothing may have been shown before that.
fn refused(source: &str) -> String {
    let user = User::default();
    let why = stopped(source, &user);
    assert!(user.questions.lock().unwrap().is_empty() && user.lists.lock().unwrap().is_empty(), "asked first: {source}");
    assert_eq!(*user.deploys.lock().unwrap(), 0, "{source}");
    why
}

fn stopped(source: &str, user: &User) -> String {
    match play(source.as_bytes(), FILES, "", Some(user)) {
        Err(Stop::Refused(refusal)) => refusal.what,
        other => panic!("{other:?}\n{source}"),
    }
}

/// What the script's `MessageBox(…)` calls show.
fn says(body: &str) -> Vec<String> {
    let user = User::default();
    installs(&format!("{body}\nCopyDataFile(\"Data/main.esp\", \"main.esp\");\nreturn true;"), &user);
    user.texts()
}

fn copies(out: &[Instruction]) -> Vec<(&str, &str)> {
    out.iter()
        .filter_map(|i| match i {
            Instruction::Copy { source, destination } => Some((source.as_str(), destination.as_str())),
            _ => None,
        })
        .collect()
}

#[test]
fn a_script_with_questions_installs_what_was_chosen() {
    let body = r#"
        // Ask, then copy.
        if (GetGameVersion() < new Version(1, 4)) { MessageBox("Too old"); return false; }
        bool hd = MessageBox("Install the HD textures?", "Textures", MessageBoxButtons.YesNo) == DialogResult.Yes;
        int[] pick = Select(new string[] { "No patch", "Patch" }, null, new string[] { "Nothing", "Adds the patch" }, "Patch", false);
        PerformBasicInstallOf(hd, pick[0]);
        SetPluginActivation("main.esp", true);
        return true;"#;
    let source = class(&format!(
        "  public static bool OnActivate() {{{body}}}\n  /* a helper */\n  private static void PerformBasicInstallOf(bool hd, int patch) {{\n    \
           InstallFileFromFomod(\"data\\\\MAIN.esp\", \"Data\\\\main.esp\");\n    \
           if (hd) CopyDataFile(\"options/HD Textures/rock.dds\", \"textures/rock.dds\");\n    \
           switch (patch) {{ case 0: break; case 1: CopyDataFile(\"options/patch.esp\", \"patch.esp\"); break; default: return; }}\n  }}"
    ));
    let main = ("Data/main.esp", "main.esp");
    let rock = ("options/HD Textures/rock.dds", "textures/rock.dds");
    let patch = ("options/patch.esp", "patch.esp");

    let user = User::new(&["Yes"], &[&[1]]);
    let out = play(source.as_bytes(), FILES, "", Some(&user)).unwrap();
    assert_eq!(copies(&out), [main, rock, patch]);
    assert_eq!(out.len(), 3);
    assert_eq!(*user.deploys.lock().unwrap(), 1, "a collection deploys first");
    let asked = user.questions.lock().unwrap().clone();
    assert_eq!((asked[0].title.as_str(), asked[0].text.as_str()), ("Textures", "Install the HD textures?"));
    assert_eq!(asked[0].buttons, ["Yes", "No"]);

    // One of a list: the first is chosen until the user picks another.
    let user = User::new(&["No"], &[&[]]);
    assert_eq!(copies(&play(source.as_bytes(), FILES, "", Some(&user)).unwrap()), [main]);
    let list = user.lists.lock().unwrap()[0].clone();
    assert_eq!((list.module_name.as_str(), list.groups[0].name.as_str(), list.next), ("My Mod", "Patch", None));
    assert_eq!(list.groups[0].pick, Pick::ExactlyOne);
    let shown: Vec<_> = list.groups[0].options.iter().map(|o| (o.name.as_str(), o.description.as_str(), o.selected)).collect();
    assert_eq!(shown, [("No patch", "Nothing", true), ("Patch", "Adds the patch", false)]);
}

#[test]
fn several_options_may_be_picked_and_have_pictures() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("Pack/fomod/images")).unwrap();
    std::fs::write(dir.path().join("Pack/fomod/images/HD.png"), "png").unwrap();
    let files: Vec<String> =
        ["Pack/a.esp", "Pack/b.esp", "Pack/c.esp", "Pack/fomod/images/HD.png", "Pack/fomod/script.cs"].map(String::from).to_vec();
    let body = r#"
        SelectOption[] options = new SelectOption[3];
        string[] names = { "a", "b", "c" };
        for (int i = 0; i < names.Length; i++)
            options[i] = new SelectOption(names[i], i == 1 ? "fomod\\images\\hd.png" : null, "The " + names[i]);
        foreach (int choice in Select(options, "Which?", true))
            InstallFileFromMod(options[choice].Item + ".esp");
        return true;"#;
    let user = User::new(&[], &[&[2, 0]]);
    let job = Job { files: &files, root: "Pack/", extracted: dir.path(), mod_name: "My Mod", prompt: Some(&user), game: &Vegas };
    let out = run(script(body).as_bytes(), &job).unwrap();
    assert_eq!(copies(&out), [("Pack/a.esp", "a.esp"), ("Pack/c.esp", "c.esp")]);
    let group = user.lists.lock().unwrap()[0].groups[0].clone();
    assert_eq!(group.pick, Pick::Any);
    assert!(group.options.iter().all(|o| !o.selected));
    let pictures: Vec<_> = group.options.iter().map(|o| o.image.clone()).collect();
    assert_eq!(pictures, [None, Some(dir.path().join("Pack/fomod/images/HD.png")), None]);
}

#[test]
fn an_unanswered_question_or_false_cancels() {
    for (body, user) in [
        ("return false;", User::default()),
        ("CopyDataFile(\"Data/main.esp\", \"main.esp\"); return ScriptExtenderPresent() && false;", User::default()),
        ("MessageBox(\"a\", \"b\", MessageBoxButtons.YesNoCancel); return true;", User::default()),
        ("Select(new string[] { \"a\" }, null, null, \"t\", false); return true;", User::default()),
        ("while (true) { }", User { gone: true, ..User::default() }),
    ] {
        let out = play(script(body).as_bytes(), FILES, "", Some(&user));
        assert!(matches!(out, Err(Stop::Cancelled)), "{body}: {out:?}");
    }
}

#[test]
fn the_basic_install_takes_all_but_the_fomod_folder() {
    let out = installs("MessageBox(\"Hello\"); return PerformBasicInstall();", &User::default());
    assert_eq!(
        copies(&out),
        [
            ("Data/main.esp", "main.esp"),
            ("Readme.txt", "Readme.txt"),
            ("options/HD Textures/rock.dds", "options/HD Textures/rock.dds"),
            ("options/patch.esp", "options/patch.esp"),
        ]
    );
    // In a wrapper folder: relative to the folder that has `fomod`.
    let files = ["Pack/", "Pack/a.esp", "Pack/fomod/script.cs", "other.txt"];
    let out = play(script("MessageBox(\"\"); return PerformBasicInstall();").as_bytes(), &files, "Pack/", Some(&User::default()));
    assert_eq!(copies(&out.unwrap()), [("Pack/a.esp", "a.esp")]);
}

#[test]
fn loops_over_the_archive() {
    let body = r#"
        List<string> done = new List<string>();
        foreach (string file in GetFomodFileList()) {
            string lower = file.ToLower();
            if (!lower.StartsWith("options/")) continue;
            string name = Path.GetFileName(file);
            if (done.Contains(name)) break;
            InstallFileFromFomod(file, lower.EndsWith(".dds") ? Path.Combine("textures", name) : name);
            done.Add(name);
        }
        MessageBox(string.Format("{0} files: {1}", done.Count, string.Join(", ", done.ToArray())));
        return done.Count == 2;"#;
    let user = User::default();
    let out = installs(body, &user);
    assert_eq!(copies(&out), [("options/HD Textures/rock.dds", "textures/rock.dds"), ("options/patch.esp", "patch.esp")]);
    assert_eq!(user.texts(), ["2 files: rock.dds, patch.esp"]);
}

#[test]
fn asks_about_plugins_and_versions() {
    let said = says(
        r#"
        MessageBox(string.Join(",", GetAllPlugins()) + "|" + string.Join(",", GetActivePlugins()));
        MessageBox("" + DataFileExists("Off.esp") + DataFileExists("data\\yup.esm") + DataFileExists("Nothing.esm"));
        MessageBox(GetGameVersion() + " " + GetFalloutVersion().Major + " " + (GetNvseVersion() >= new Version("5.1")));
        MessageBox((GetFoseVersion() == null) + " " + (GetSkseVersion() != null) + " " + ScriptExtenderPresent());
        MessageBox("" + (GetFommVersion() > new Version(0, 13, 21, 0)) + (GetModManagerVersion() == GetFommVersion()));
        MessageBox("" + (GetLastError() == null) + new Version(1, 2) + (new Version(1, 2) < new Version(1, 2, 0)));"#,
    );
    assert_eq!(
        said,
        [
            "falloutnv.esm,yup.esm,off.esp|falloutnv.esm,yup.esm",
            "TrueTrueFalse",
            "1.4.0.525 1 True",
            "True False True",
            "TrueTrue",
            "True1.2True",
        ]
    );
}

#[test]
fn ini_edits_and_load_order() {
    let out = installs(
        r#"bool a = EditFalloutINI("Archive", "bInvalidateOlderFiles", "1", true);
           bool b = EditIni("FalloutPrefs.ini", "Display", "bFull Screen", "0");
           SetPluginActivation("main.esp", false); SetLoadOrder(new int[] { 0 }); SetPluginOrderIndex("main.esp", 3);
           InstallFileFromMod("Data/main.esp");
           return a && b;"#,
        &User::default(),
    );
    let edit = |ini: &str, section: &str, key: &str, value: &str| Instruction::IniEdit {
        destination: ini.into(),
        section: section.into(),
        key: key.into(),
        value: value.into(),
    };
    assert_eq!(out[0], edit("fallout.ini", "Archive", "bInvalidateOlderFiles", "1"));
    assert_eq!(out[1], edit("FalloutPrefs.ini", "Display", "bFull Screen", "0"));
    assert!(matches!(&out[2], Instruction::Error { fatal: false, message } if message.contains("load order")), "{out:?}");
    assert_eq!(copies(&out), [("Data/main.esp", "main.esp")]);
    assert_eq!(out.len(), 4);
}

/// The expected values are what C# gives.
#[test]
fn computes_as_csharp_does() {
    for (body, expected) in [
        (r#"MessageBox("" + (7 / 2) + (-7 / 2) + (-7 % 3) + (1 + 2 * 3 - 4));"#, "3-3-13"),
        (r#"MessageBox(1 + 2 + "a" + 1 + 2);"#, "3a12"),
        (r#"int big = 2147483647; big++; MessageBox("" + big);"#, "-2147483648"),
        (r#"MessageBox("" + (0x10 | 1) + (6 & 3) + (5 ^ 1) + true + 'x' + null);"#, "1724Truex"),
        (r#"MessageBox("" + (true || false && false) + (true ^ true) + !true);"#, "TrueFalseFalse"),
        (r#"int i = 5; int j = i++ + ++i; i -= 2; i *= 3; MessageBox(i + " " + j);"#, "15 12"),
        (r#"MessageBox(@"C:\""x""" + "\t\"\\\u0041" + '\'');"#, "C:\\\"x\"\t\"\\A'"),
        (r#"string s = null; s += "a"; s = s ?? "b"; MessageBox(s + (s == "a"));"#, "aTrue"),
        (r#"string s = null; MessageBox(string.IsNullOrEmpty(s) + (s ?? "none") + String.Empty);"#, "Truenone"),
        (r#"MessageBox("Héllo".ToUpper() + "Héllo".Length + "Héllo"[1] + "a-b".Replace("-", "+"));"#, "HÉLLO5éa+b"),
        (r#"MessageBox("" + "abcabc".IndexOf("c") + "abcabc".IndexOf('c', 3) + "abc".LastIndexOf("z"));"#, "25-1"),
        (r#"MessageBox("abcdef".Substring(4) + "abcdef".Substring(1, 2) + " x ".Trim() + "a".Equals("A"));"#, "efbcxFalse"),
        (r#"MessageBox("" + "Main.ESP".EndsWith(".esp") + "Main.ESP".EndsWith(".esp", StringComparison.OrdinalIgnoreCase));"#, "FalseTrue"),
        (r#"MessageBox("a/b\\c//d".Split('/', '\\').Length + "," + "a//b".Split(new char[] {'/'}, StringSplitOptions.RemoveEmptyEntries)[1]);"#, "5,b"),
        (r#"MessageBox(Path.GetFileNameWithoutExtension("x\\y/z.tar.gz") + Path.GetExtension("z.gz") + Path.GetDirectoryName("a/b/c"));"#, "z.tar.gza\\b"),
        (r#"int[] a = new int[3]; a[1] += 4; int[] b = a; b[2] = 1; MessageBox("" + a[0] + a[1] + a[2] + Array.IndexOf(a, 4));"#, "0411"),
        (r#"string[] a = new[] { "x", "y" }; MessageBox(Array.IndexOf(a, "y") + " " + Array.IndexOf(a, "Y"));"#, "1 -1"),
        (r#"var l = new List<int> { 3, 4 }; l.Insert(0, 2); l.RemoveAt(1); l.Remove(9); MessageBox(l.Count + "" + l[0] + l[1] + l.IndexOf(4));"#, "2241"),
        (r#"int n = 0; do { n++; if (n == 2) continue; } while (n < 4); while (true) { if (++n > 6) break; } MessageBox("" + n);"#, "7"),
        (r#"int s = 0; for (int i = 0, j = 9; i < j; i++, j--) { s += j - i; } MessageBox("" + s);"#, "25"),
        (r#"string r = ""; foreach (string x in new string[] { "a", "b" }) { switch (x) { case "a": r += 1; break; case "b": case "c": r += 2; break; } } MessageBox(r);"#, "12"),
        (r#"DialogResult d = DialogResult.No; MessageBox(d + " " + (d != DialogResult.Yes) + MessageBoxButtons.OKCancel);"#, "No TrueOKCancel"),
        (r#"MessageBox(string.Format("{0}{{}}{1}{0}", 1, "b") + 5.ToString() + true.ToString());"#, "1{}b15True"),
        (r#"const int k = 2; int y = k > 1 ? k == 2 ? 7 : 8 : 9; { int z = 1; y += z; } { int z = 2; y += z; } MessageBox("" + y);"#, "10"),
        (r#"if (false) MessageBox("no"); else if (1 == 2) MessageBox("no"); else MessageBox("a" + Environment.NewLine + "b");"#, "a\nb"),
    ] {
        assert_eq!(says(body), [expected], "{body}");
    }
}

#[test]
fn fields_and_helpers() {
    let members = r#"
        #region Data
        private const string Folder = "options/";
        public static readonly string[] Names = new string[] { "patch.esp" };
        static int calls;
        static bool ready = Names.Length == 1;
        #endregion
        static int Fib(int n) { calls++; return n < 2 ? n : Fib(n - 1) + Fib(n - 2); }
        static string Join(string a, string b) { return a + b; }
        public static bool OnActivate() {
            int calls = 1; // hides the field
            MessageBox("" + Fib(10) + ready + calls + Count());
            InstallFileFromMod(Join(Folder, Names[0]), Names[0]);
            return true;
        }
        internal static int Count() { return calls; }"#;
    let user = User::default();
    let out = play(class(members).as_bytes(), FILES, "", Some(&user)).unwrap();
    assert_eq!(user.texts(), ["55True1177"]);
    assert_eq!(copies(&out), [("options/patch.esp", "patch.esp")]);
}

/// All parts of a `switch` share their variables, as in C#.
#[test]
fn a_variable_of_another_case_is_not_the_field() {
    let members = r#"
        static int n = 5;
        static void Set() { switch (2) { case 1: int n = 1; break; case 2: n = 2; MessageBox("" + n); break; } }
        public static bool OnActivate() { Set(); MessageBox("" + n); return PerformBasicInstall(); }"#;
    let user = User::default();
    play(class(members).as_bytes(), FILES, "", Some(&user)).unwrap();
    assert_eq!(user.texts(), ["2", "5"]);
    let unset = members.replace("n = 2; ", "");
    assert!(stopped(&class(&unset), &User::default()).contains("before it has a value"));
}

#[test]
fn anything_unknown_refuses_the_whole_script_before_asking() {
    let ask = "MessageBox(\"First\");";
    for (body, names) in [
        ("System.IO.File.Delete(\"x\"); return true;", "System.IO.File.Delete"),
        ("File.ReadAllText(\"x\"); return true;", "File"),
        ("System.Diagnostics.Process.Start(\"calc\"); return true;", "System.Diagnostics.Process.Start"),
        ("Type t = typeof(Script); return true;", "Type"),
        ("object o = null; return true;", "object"),
        ("double d = 1; return true;", "double"),
        ("return 1.5 > 1;", "1."),
        ("byte[] b = GetFileFromFomod(\"a\"); return true;", "byte"),
        ("GenerateDataFile(\"a\", GetFileFromMod(\"b\")); return true;", "GenerateDataFile"),
        ("GetExistingDataFileList(\"\", \"*\", true); return true;", "GetExistingDataFileList"),
        ("return GetFalloutIniInt(\"a\", \"b\") == 1;", "GetFalloutIniInt"),
        ("return DataFileExists(\"textures/a.dds\");", "textures/a.dds"),
        ("CreateCustomForm(); return true;", "CreateCustomForm"),
        ("try { return true; } catch { return false; }", "try"),
        ("throw null;", "throw"),
        ("goto end;", "goto"),
        ("return (int)1 == 1;", "(int)"),
        ("return new Random() == null;", "Random"),
        ("string s = \"a\"; return s.GetType() == null;", "GetType"),
        ("string s = \"a\"; return s.GetHashCode() == 1;", "GetHashCode"),
        ("return \"a\".PadLeft == null;", "PadLeft"),
        ("return Path.GetTempPath() == \"\";", "GetTempPath"),
        ("return Environment.MachineName == \"\";", "MachineName"),
        ("return missing;", "missing"),
        ("Helper(); return true;", "Helper"),
        ("PerformBasicInstall(1); return true;", "PerformBasicInstall"),
        ("var f = delegate { }; return true;", "delegate"),
        ("Select(new string[0], x => x, null, \"\", true); return true;", "=>"),
        ("int a = 1; int a = 2; return true;", "a"),
        ("const int a = 1; a = 2; return true;", "a"),
        ("foreach (int i in new int[1]) i = 2; return true;", "i"),
        ("1 + 1; return true;", "statement"),
        ("return $\"a\" == \"\";", "$"),
        ("return MessageBoxButtons.Maybe == null;", "Maybe"),
        ("return @class == 1;", "@"),
        ("int i = 99999999999; return true;", "99999999999"),
    ] {
        let why = refused(&script(&format!("{ask} {body}")));
        assert!(why.contains(names), "{body}: {why}");
    }
    let main = "public static bool OnActivate() { return true; }";
    for (source, names) in [
        (String::new(), "ends"),
        ("class Script : Other { }".into(), "Other"),
        (class(""), "OnActivate"),
        (class("static void OnActivate() { }"), "OnActivate"),
        (class("bool OnActivate() { return true; }"), "static"),
        (class(&format!("{main} static int X {{ get {{ return 1; }} }}")), "{"),
        (class(&format!("{main} static bool Select(int i) {{ return true; }}")), "Select"),
        (class(&format!("{main} static int A() {{ return 1; }} static int A(int i) {{ return 1; }}")), "A"),
        (class(&format!("[DllImport(\"x\")] {main}")), "["),
        (class(&format!("{main} static extern int A();")), "extern"),
        (format!("{} class Other {{ }}", class(main)), "class"),
        (format!("using System; using Evil.Thing; {}", class(main)), "Evil"),
        (format!("using M = System.IO.File; {}", class(main)), "M"),
        (format!("namespace A {{ {} }}", class(main)), "namespace"),
        (format!("#define X\n{}", class(main)), "#define"),
        (class("public static bool OnActivate() { return true; "), "ends"),
        (class("public static bool OnActivate() { MessageBox(\"a); return true; }"), "text"),
    ] {
        let why = refused(&source);
        assert!(why.contains(names), "{source}: {why}");
    }
}

#[test]
fn a_mistake_while_running_installs_nothing() {
    for (body, names) in [
        ("int[] a = new int[2]; a[2] = 1; return true;", "2"),
        ("string s = null; return s.Length == 0;", "null"),
        ("int z = 0; return 1 / z == 0;", "zero"),
        ("int x; return x == 0;", "x"),
        ("int x = \"a\"; return true;", "text"),
        ("return \"a\" == 1;", "kinds"),
        ("return \"abc\".Substring(4) == \"\";", "Substring"),
        ("if (1) return true; return false;", "bool"),
        ("switch (1) { case 1: MessageBox(\"\"); } return true;", "switch"),
        ("List<int> l = new List<int> { 1 }; foreach (int i in l) l.Add(i); return true;", "changed"),
        ("string p = \"textures/a.dds\"; return DataFileExists(p);", "textures/a.dds"),
        ("CopyDataFile(\"gone.esp\", \"a.esp\"); return true;", "gone.esp"),
        ("CopyDataFile(\"options\", \"a\"); return true;", "folder"),
        ("CopyDataFile(\"../../secret\", \"a\"); return true;", ".."),
        ("CopyDataFile(\"C:\\\\secret\", \"a\"); return true;", "secret"),
        ("CopyDataFile(\"Data/main.esp\", \"../a.esp\"); return true;", ".."),
        ("CopyDataFile(\"Data/main.esp\", \"C:\\\\a.esp\"); return true;", "a.esp"),
        ("CopyDataFile(\"Data/main.esp\", \"textures/\"); return true;", "textures/"),
        ("CopyDataFile(\"Data/main.esp\", \"Data\"); CopyDataFile(\"Data/main.esp\", \"\"); return true;", "path"),
        ("EditIni(\"a.ini\", \"b\", \"c\", \"d\\n[e]\"); return true;", "line"),
        ("EditIni(\"../a.ini\", \"b\", \"c\", \"d\"); return true;", "../a.ini"),
        ("Select(new string[0], null, null, \"t\", true); return true;", "nothing"),
        ("return true;", "no files"),
    ] {
        let why = stopped(&script(body), &User::default());
        assert!(why.contains(names), "{body}: {why}");
    }
}

#[test]
fn a_script_cannot_run_away() {
    let nest = |open: &str, middle: &str, close: &str, n: usize| format!("{}{middle}{}", open.repeat(n), close.repeat(n));
    for body in [
        "while (true) { }".to_string(),
        "for (;;) ;".to_string(),
        "string s = \"xxxxxxxxxxxxxxxx\"; while (true) s += s;".to_string(),
        "string s = \"xxxxxxxxxxxxxxxx\"; for (int i = 0; i < 16; i++) s += s; s = s.Replace(\"x\", s); return true;".to_string(),
        "int[] a = new int[2000000000]; return true;".to_string(),
        "List<int> l = new List<int>(); while (true) l.Add(1);".to_string(),
        "while (true) GetModFileList();".to_string(),
        "while (true) EditIni(\"a\", \"b\", \"c\", \"d\");".to_string(),
        format!("return {};", nest("(", "true", ")", 50_000)),
        format!("return {}true;", "!".repeat(50_000)),
        format!("return {}1 == 1;", "1 + ".repeat(50_000)),
        nest("{", "return true;", "}", 50_000),
        format!("{} return true;", "if (true) ".repeat(20_000)),
        format!("string{} a; return true;", "[]".repeat(50_000)),
        format!("return true; // {}", "x".repeat(2_000_000)),
    ] {
        stopped(&script(&body), &User::default());
    }
    let endless = class("static int Down(int n) { return 1 + Down(n + 1); } public static bool OnActivate() { return Down(0) == 1; }");
    stopped(&endless, &User::default());
    // A long but ordinary script is fine.
    let long = format!("string s = \"\"; {} return PerformBasicInstall();", "if (s == \"b\") { s += \"a\"; } else ".repeat(150) + "s = \"b\";");
    installs(&long, &User::default());
    installs(&format!("string s = {}\"\"; return PerformBasicInstall();", "\"line\\n\" + ".repeat(200)), &User::default());
}

#[test]
fn with_no_one_to_ask_only_notices_pass() {
    let notice = script("MessageBox(\"Installing\", \"Hello\"); return PerformBasicInstall();");
    assert_eq!(copies(&play(notice.as_bytes(), FILES, "", None).unwrap()).len(), 4);
    for ask in ["MessageBox(\"a\", \"b\", MessageBoxButtons.YesNo);", "Select(new string[] { \"a\" }, null, null, \"t\", true);"] {
        let out = play(script(&format!("{ask} return PerformBasicInstall();")).as_bytes(), FILES, "", None);
        assert!(matches!(&out, Err(Stop::Refused(r)) if r.what.contains("asks")), "{out:?}");
    }
}

#[test]
fn reads_the_encodings_scripts_come_in() {
    let source = script("MessageBox(\"Größe\"); return PerformBasicInstall();");
    let utf16: Vec<u16> = std::iter::once(0xfeff).chain(source.encode_utf16()).collect();
    let little: Vec<u8> = utf16.iter().flat_map(|u| u.to_le_bytes()).collect();
    let big: Vec<u8> = utf16.iter().flat_map(|u| u.to_be_bytes()).collect();
    let bom = [b"\xef\xbb\xbf", source.as_bytes()].concat();
    for bytes in [source.into_bytes(), bom, little, big] {
        let user = User::default();
        play(&bytes, FILES, "", Some(&user)).unwrap();
        assert_eq!(user.texts(), ["Größe"]);
    }
}

/// Damaged scripts are refused or run; they never crash the app or get out
/// of the archive.
#[test]
fn damaged_scripts_do_no_harm() {
    let body = r#"
        string[] names = { "a", "b" }; List<string> l = new List<string>(names); int n = 0;
        foreach (string f in GetModFileList()) { if (f.EndsWith(".esp") && n < 3) { CopyDataFile(f, "x/" + Path.GetFileName(f)); n++; } }
        for (int i = 0; i < l.Count; i++) { switch (l[i]) { case "a": n += 1; break; default: n -= 1; break; } }
        MessageBox(string.Format("{0} {1}", n, l[0].Substring(0, 1)) + GetGameVersion());
        return n > 0 ? true : false;"#;
    let source: Vec<char> = script(body).chars().collect();
    let mut seed = 7u64;
    let mut next = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (seed >> 33) as usize % n
    };
    let (mut ran, mut refused) = (0, 0);
    for _ in 0..1500 {
        let mut text = source.clone();
        // Move a piece of it elsewhere: often still a script.
        if next(2) == 0 {
            let (from, to) = (next(text.len() - 12), next(text.len() - 12));
            let piece: Vec<char> = text[from..from + 1 + next(12)].to_vec();
            text.splice(to..to + next(12), piece);
        }
        for _ in 0..next(3) {
            let at = next(text.len());
            match next(4) {
                0 => text.truncate(at.max(1)),
                1 => _ = text.remove(at),
                2 => text[at] = ['(', '}', '"', ';', '9', '.', '[', '\'', '-', 'é'][next(10)],
                _ => text.swap(at, 0),
            }
        }
        let text: String = text.into_iter().collect();
        match play(text.as_bytes(), FILES, "", Some(&User::default())) {
            Ok(out) => {
                ran += 1;
                for (from, to) in copies(&out) {
                    assert!(FILES.contains(&from) && crate::fsops::confined_rel(to).is_some(), "{from} {to}");
                }
            }
            Err(stop) => {
                // What a panic turns into.
                assert!(!matches!(&stop, Stop::Refused(r) if r.what == "it could not be run"), "{text}");
                refused += 1;
            }
        }
    }
    assert!(ran > 0 && refused > 0, "{ran} ran, {refused} refused");
}
