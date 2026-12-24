//! Looks over a whole script before it runs, so one that uses something
//! unknown is refused before it asks or does anything: every name must be a
//! variable or function of the script, or one of the functions and members
//! listed here.

use super::parse::{Class, Expr, ExprKind, Name, Parsed, Script, Stmt, StmtKind, Type, is_type_name, refuse, unsupported};

/// The script API (`CSharpBaseScript`) as far as it is supported, with the
/// number of arguments. Left out: everything that reads or writes files
/// itself (`GetExistingDataFile`, `GetFileFromMod`, `GenerateDataFile`), reads
/// INI files, or draws its own windows (`CreateCustomForm`, `ImageSelect`).
const API: &[(&str, &[usize])] = &[
    ("PerformBasicInstall", &[0]),
    ("CopyDataFile", &[2]),
    ("InstallFileFromMod", &[1, 2]),
    ("InstallFileFromFomod", &[1, 2]),
    ("GetModFileList", &[0]),
    ("GetFomodFileList", &[0]),
    ("DataFileExists", &[1]),
    ("MessageBox", &[1, 2, 3]),
    ("Select", &[3, 5]),
    ("GetModManagerVersion", &[0]),
    ("GetFommVersion", &[0]),
    ("GetGameVersion", &[0]),
    ("GetFalloutVersion", &[0]),
    ("GetSkseVersion", &[0]),
    ("GetFoseVersion", &[0]),
    ("GetNvseVersion", &[0]),
    ("ScriptExtenderPresent", &[0]),
    ("GetAllPlugins", &[0]),
    ("GetActivePlugins", &[0]),
    ("SetPluginActivation", &[2]),
    ("SetPluginOrderIndex", &[2]),
    ("SetLoadOrder", &[1, 2]),
    ("EditIni", &[4]),
    ("EditFalloutINI", &[4]),
    ("GetLastError", &[0]),
];

const ANY: &[usize] = &[];

const STATIC_METHODS: &[(Class, &str, &[usize])] = &[
    (Class::String, "IsNullOrEmpty", &[1]),
    (Class::String, "Format", ANY),
    (Class::String, "Join", &[2]),
    (Class::Array, "IndexOf", &[2]),
    (Class::Path, "GetFileName", &[1]),
    (Class::Path, "GetFileNameWithoutExtension", &[1]),
    (Class::Path, "GetExtension", &[1]),
    (Class::Path, "GetDirectoryName", &[1]),
    (Class::Path, "Combine", &[2]),
];

const MEMBERS: &[&str] = &["Length", "Count", "Major", "Minor", "Build", "Revision", "Item", "Preview", "Desc"];

const METHODS: &[(&str, &[usize])] = &[
    ("ToString", &[0]),
    ("Equals", &[1, 2]),
    ("CompareTo", &[1]),
    ("ToLower", &[0]),
    ("ToLowerInvariant", &[0]),
    ("ToUpper", &[0]),
    ("ToUpperInvariant", &[0]),
    ("Trim", &[0]),
    ("TrimStart", &[0]),
    ("TrimEnd", &[0]),
    ("StartsWith", &[1, 2]),
    ("EndsWith", &[1, 2]),
    ("Contains", &[1]),
    ("IndexOf", &[1, 2]),
    ("LastIndexOf", &[1, 2]),
    ("Replace", &[2]),
    ("Substring", &[1, 2]),
    ("Split", ANY),
    ("Add", &[1]),
    ("AddRange", &[1]),
    ("Insert", &[2]),
    ("Remove", &[1]),
    ("RemoveAt", &[1]),
    ("Clear", &[0]),
    ("ToArray", &[0]),
];

fn takes(counts: &[usize], args: &[Expr]) -> bool {
    counts.is_empty() || counts.contains(&args.len())
}

/// Is `path` just a plugin's name (`Data/` before it is fine)? Whether such a
/// file is there is answered from the plugin list; nothing else in the game
/// folder is looked at.
pub(super) fn plugin_name(path: &str) -> Option<&str> {
    let path = path.trim();
    let name = match path.get(..5) {
        Some(folder) if folder.eq_ignore_ascii_case("data/") || folder.eq_ignore_ascii_case("data\\") => &path[5..],
        _ => path,
    };
    (!name.contains(['/', '\\', ':']) && crate::games::gamebryo::plugins::is_plugin(name)).then_some(name)
}

pub(super) fn other_game_file<T>(line: u32, path: &str) -> Parsed<T> {
    refuse(line, format!("it looks for \"{path}\" in the game folder"))
}

struct Checker<'s> {
    script: &'s Script,
    /// Variables in scope and whether they may not change.
    locals: Vec<(Name, bool)>,
}

pub(super) fn check(script: &Script) -> Parsed<()> {
    let known = |name: &str| API.iter().any(|(f, _)| *f == name) || is_type_name(name);
    let names: Vec<(&Name, u32)> =
        script.fields.iter().map(|f| (&f.name, f.line)).chain(script.functions.iter().map(|f| (&f.name, f.line))).collect();
    for (i, (name, line)) in names.iter().enumerate() {
        if known(name) || names[..i].iter().any(|(n, _)| n == name) {
            return refuse(*line, format!("\"{name}\" is defined twice"));
        }
    }
    let main = script.functions.iter().find(|f| &*f.name == "OnActivate");
    if !main.is_some_and(|f| f.params.is_empty() && f.result == Some(Type::Bool)) {
        return refuse(0, "it has no \"static bool OnActivate()\"");
    }
    let mut checker = Checker { script, locals: Vec::new() };
    for field in &script.fields {
        if let Some(value) = &field.value {
            checker.expr(value)?;
        }
    }
    for function in &script.functions {
        checker.locals.clear();
        for (_, name) in &function.params {
            checker.declare(name, false, function.line)?;
        }
        checker.block(&function.body)?;
    }
    Ok(())
}

impl Checker<'_> {
    fn declare(&mut self, name: &Name, constant: bool, line: u32) -> Parsed<()> {
        if self.locals.iter().any(|(n, _)| n == name) {
            return refuse(line, format!("\"{name}\" is declared twice"));
        }
        self.locals.push((name.clone(), constant));
        Ok(())
    }

    /// Whether the variable `name` may not change; `None`: there is no such one.
    fn constant(&self, name: &Name) -> Option<bool> {
        let local = self.locals.iter().rev().find(|(n, _)| n == name).map(|(_, constant)| *constant);
        local.or_else(|| self.script.fields.iter().find(|f| f.name == *name).map(|f| f.constant))
    }

    fn block(&mut self, stmts: &[Stmt]) -> Parsed<()> {
        let outer = self.locals.len();
        for stmt in stmts {
            self.stmt(stmt)?;
        }
        self.locals.truncate(outer);
        Ok(())
    }

    fn stmt(&mut self, stmt: &Stmt) -> Parsed<()> {
        match &stmt.kind {
            StmtKind::Block(stmts) => self.block(stmts)?,
            StmtKind::Local { constant, names, .. } => {
                for (name, value) in names {
                    if let Some(value) = value {
                        self.expr(value)?;
                    }
                    self.declare(name, *constant, stmt.line)?;
                }
            }
            StmtKind::Eval(value) => self.expr(value)?,
            StmtKind::Assign { target, value, .. } => {
                self.changes(target)?;
                self.expr(value)?;
            }
            StmtKind::If { branches, otherwise } => {
                for (test, body) in branches {
                    self.expr(test)?;
                    self.stmt(body)?;
                }
                if let Some(body) = otherwise {
                    self.stmt(body)?;
                }
            }
            StmtKind::While { test, body } | StmtKind::DoWhile { body, test } => {
                self.expr(test)?;
                self.stmt(body)?;
            }
            StmtKind::For { first, test, each, body } => {
                let outer = self.locals.len();
                for stmt in first {
                    self.stmt(stmt)?;
                }
                if let Some(test) = test {
                    self.expr(test)?;
                }
                for stmt in each {
                    self.stmt(stmt)?;
                }
                self.stmt(body)?;
                self.locals.truncate(outer);
            }
            StmtKind::ForEach { name, of, body, .. } => {
                self.expr(of)?;
                let outer = self.locals.len();
                self.declare(name, true, stmt.line)?;
                self.stmt(body)?;
                self.locals.truncate(outer);
            }
            StmtKind::Switch { on, sections } => {
                self.expr(on)?;
                let outer = self.locals.len();
                for section in sections {
                    for label in section.labels.iter().flatten() {
                        self.expr(label)?;
                        if !self.is_label(label) {
                            return refuse(label.line, "a \"case\" isn't a fixed value");
                        }
                    }
                    for stmt in &section.body {
                        self.stmt(stmt)?;
                    }
                }
                self.locals.truncate(outer);
            }
            StmtKind::Break | StmtKind::Continue | StmtKind::Return(None) => {}
            StmtKind::Return(Some(value)) => self.expr(value)?,
        }
        Ok(())
    }

    fn is_label(&self, label: &Expr) -> bool {
        match &label.kind {
            ExprKind::Null | ExprKind::Bool(_) | ExprKind::Int(_) | ExprKind::Char(_) | ExprKind::Text(_) => true,
            ExprKind::Static(class, _) => matches!(class, Class::Enum(_)),
            ExprKind::Negate(value) => matches!(value.kind, ExprKind::Int(_)),
            ExprKind::Name(name) => self.constant(name) == Some(true),
            _ => false,
        }
    }

    /// `target` is given a value.
    fn changes(&mut self, target: &Expr) -> Parsed<()> {
        match &target.kind {
            ExprKind::Name(name) if self.constant(name) == Some(true) => refuse(target.line, format!("\"{name}\" can't change")),
            _ => self.expr(target),
        }
    }

    /// `System.IO.File.Delete`, when it starts with a name that isn't known.
    fn unknown(&self, expr: &Expr) -> Option<String> {
        match &expr.kind {
            ExprKind::Name(name) => self.constant(name).is_none().then(|| name.to_string()),
            ExprKind::Member(of, name) | ExprKind::MethodCall(of, name, _) => Some(format!("{}.{name}", self.unknown(of)?)),
            _ => None,
        }
    }

    fn expr(&mut self, expr: &Expr) -> Parsed<()> {
        let line = expr.line;
        if let Some(name) = self.unknown(expr) {
            return unsupported(line, &name);
        }
        match &expr.kind {
            ExprKind::Step { target, .. } => return self.changes(target),
            ExprKind::Member(_, name) if !MEMBERS.contains(&&**name) => return unsupported(line, name),
            ExprKind::Static(class, name) => {
                let known = match class {
                    Class::Enum(e) => e.members().contains(&&**name),
                    Class::String => &**name == "Empty",
                    Class::Environment => &**name == "NewLine",
                    Class::Array | Class::Path => false,
                };
                if !known {
                    return unsupported(line, name);
                }
            }
            ExprKind::Call(name, args) => {
                let own = self.script.functions.iter().find(|f| f.name == *name).map(|f| f.params.len() == args.len());
                let known = own.or_else(|| API.iter().find(|(f, _)| *f == &**name).map(|(_, counts)| takes(counts, args)));
                match known {
                    Some(true) => {}
                    Some(false) => return refuse(line, format!("\"{name}\" is used with {} values", args.len())),
                    None => return unsupported(line, name),
                }
                if let ("DataFileExists", [Expr { kind: ExprKind::Text(path), .. }]) = (&**name, args.as_slice())
                    && plugin_name(path).is_none()
                {
                    return other_game_file(line, path);
                }
            }
            ExprKind::StaticCall(class, name, args) => {
                if !STATIC_METHODS.iter().any(|(c, m, counts)| c == class && *m == &**name && takes(counts, args)) {
                    return unsupported(line, name);
                }
            }
            ExprKind::MethodCall(_, name, args) if !METHODS.iter().any(|(m, counts)| *m == &**name && takes(counts, args)) => {
                return unsupported(line, name);
            }
            _ => {}
        }
        expr.children().into_iter().try_for_each(|child| self.expr(child))
    }
}
