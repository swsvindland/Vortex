//! Runs `fomod/script.cs`: reads it ([`super::parse`]), looks it over
//! ([`super::check`]) and then walks through it, statement by statement.
//!
//! No C# is compiled or run, and a script reaches nothing but what is written
//! here: the names of the archive's files, the user's answers, the list of
//! plugins and the versions of the game and its script extender. What it
//! "installs" is only noted down as [`Instruction`]s, which are handed out
//! when it ends well; a mistake on the way throws them away. Steps, memory and
//! nesting are limited.
//!
//! The functions answer as upstream's do (`CSharpBaseScript`,
//! `ScriptFunctionProxy`), except where noted.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use super::check::{check, other_game_file, plugin_name};
use super::parse::{Class, Enum, Expr, ExprKind, Function, Name, Op, Refusal, Script, Stmt, StmtKind, Type, parse};
use crate::install::fomod::{PickOption, pick_dialog};
use crate::install::{FomodPrompt, Instruction, Question, QuestionKind, paths};

/// The Vortex release this port follows: what scripts get as the mod
/// manager's version. They compare it with the versions of FOMM (0.x).
const MANAGER_VERSION: &str = "2.12.0";

/// Work a script may do: about one step per operation, and more for long texts.
const MAX_STEPS: u64 = 20_000_000;
/// Memory it may ask for altogether, in bytes.
const MAX_MEMORY: usize = 128 * 1024 * 1024;
/// Calls and expressions inside each other.
const MAX_DEPTH: u32 = 2_000;
/// Enough for `MAX_DEPTH` in a debug build.
const STACK: usize = 128 * 1024 * 1024;
/// What one value costs.
const VALUE: usize = 32;

/// A script extender's loader in the game folder.
pub(super) enum Loader {
    Missing,
    /// There, but without a version.
    Unreadable,
    Version(String),
}

/// What a script may learn about the game.
pub(super) trait Game: Sync {
    fn version(&self) -> Option<String>;
    /// `extender`: `fose`, `nvse` or `skse`.
    fn loader(&self, extender: &str) -> Loader;
    /// Is the game's own script extender there?
    fn extender_present(&self) -> bool;
    /// The installed plugins and whether they are active, in load order.
    fn plugins(&self) -> anyhow::Result<Vec<(String, bool)>>;
}

pub(super) struct Job<'a> {
    /// The archive's files, and the folder in it that has `fomod/`.
    pub files: &'a [String],
    pub root: &'a str,
    /// Where the archive is unpacked (for the pictures of options).
    pub extracted: &'a Path,
    pub mod_name: &'a str,
    pub prompt: Option<&'a dyn FomodPrompt>,
    pub game: &'a dyn Game,
}

#[derive(Debug)]
pub(super) enum Stop {
    /// The script uses something unknown or made a mistake.
    Refused(Refusal),
    /// The user cancelled, or the script did (`return false`).
    Cancelled,
}

impl From<Refusal> for Stop {
    fn from(refusal: Refusal) -> Self {
        Stop::Refused(refusal)
    }
}

type Ran<T> = Result<T, Stop>;

/// Run the script `source` and return what it installs.
pub(super) fn run(source: &[u8], job: &Job) -> Ran<Vec<Instruction>> {
    let runtime = tokio::runtime::Handle::try_current().ok();
    // Its own thread: for the stack.
    std::thread::scope(|scope| {
        let work = || {
            // `before_dialog` may need it.
            let _runtime = runtime.as_ref().map(|r| r.enter());
            run_here(source, job)
        };
        let failed = || Stop::Refused(Refusal { line: 0, what: "it could not be run".into() });
        std::thread::Builder::new()
            .name("installer-script".into())
            .stack_size(STACK)
            .spawn_scoped(scope, work)
            .map_err(|_| failed())?
            .join()
            .unwrap_or_else(|_| Err(failed()))
    })
}

fn run_here(source: &[u8], job: &Job) -> Ran<Vec<Instruction>> {
    let script = parse(&decode(source))?;
    check(&script)?;
    if let Some(prompt) = job.prompt {
        prompt.before_dialog();
    }
    let mut machine = Machine {
        script: &script,
        job,
        files: job.files.iter().filter(|f| !paths::is_dir(f)).filter_map(|f| Some((f.strip_prefix(job.root)?.to_lowercase(), f))).collect(),
        fields: script.fields.iter().map(|f| default(&f.kind)).collect(),
        locals: Vec::new(),
        frame: 0,
        plugins: None,
        out: Vec::new(),
        steps: 0,
        looked: 0,
        memory: 0,
        depth: 0,
        line: 0,
    };
    for (i, field) in script.fields.iter().enumerate() {
        if let Some(value) = &field.value {
            let value = machine.eval(value)?;
            machine.fits(&field.kind, &value)?;
            machine.fields[i] = value;
        }
    }
    let main = script.functions.iter().find(|f| &*f.name == "OnActivate").expect("checked");
    let done = machine.call(main, Vec::new())?;
    if !matches!(done, Some(Value::Bool(true))) {
        return Err(Stop::Cancelled);
    }
    if !machine.out.iter().any(|i| matches!(i, Instruction::Copy { .. })) {
        machine.line = 0;
        return machine.refuse("it installed no files");
    }
    Ok(machine.out)
}

/// The script's text, as .NET's `StreamReader` reads it: by its byte order
/// mark, else UTF-8.
fn decode(bytes: &[u8]) -> String {
    let utf16 = |read: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|b| read(*b)).collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, ..] => utf16(u16::from_le_bytes),
        [0xfe, 0xff, ..] => utf16(u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned(),
    }
}

/// An array's or list's items: shared by everyone who has it, as in C#.
#[derive(Debug)]
struct Items {
    kind: Type,
    values: RefCell<Vec<Value>>,
    /// Counts a list's changes: a `foreach` over it notices them.
    changes: Cell<u32>,
}

#[derive(Debug)]
struct SelectOption {
    item: Value,
    preview: Value,
    description: Value,
}

#[derive(Debug, Clone)]
enum Value {
    Null,
    Bool(bool),
    Int(i32),
    Char(char),
    Text(Name),
    /// Up to four numbers; -1: not given.
    Version([i32; 4]),
    Option(Rc<SelectOption>),
    Enum(Enum, usize),
    Array(Rc<Items>),
    List(Rc<Items>),
}

impl Value {
    fn what(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "a bool",
            Value::Int(_) => "a number",
            Value::Char(_) => "a character",
            Value::Text(_) => "a text",
            Value::Version(_) => "a version",
            Value::Option(_) => "an option",
            Value::Enum(..) => "a fixed value",
            Value::Array(_) => "an array",
            Value::List(_) => "a list",
        }
    }
}

/// What a variable of this type starts with.
fn default(kind: &Type) -> Value {
    match kind {
        Type::Bool => Value::Bool(false),
        Type::Int => Value::Int(0),
        Type::Char => Value::Char('\0'),
        Type::Enum(e) => Value::Enum(*e, 0),
        Type::SelectOption => Value::Option(Rc::new(SelectOption { item: Value::Null, preview: Value::Null, description: Value::Null })),
        Type::Text | Type::Version | Type::Array(_) | Type::List(_) => Value::Null,
    }
}

fn type_of(value: &Value) -> Option<Type> {
    Some(match value {
        Value::Null => return None,
        Value::Bool(_) => Type::Bool,
        Value::Int(_) => Type::Int,
        Value::Char(_) => Type::Char,
        Value::Text(_) => Type::Text,
        Value::Version(_) => Type::Version,
        Value::Option(_) => Type::SelectOption,
        Value::Enum(e, _) => Type::Enum(*e),
        Value::Array(items) => Type::Array(items.kind.clone().into()),
        Value::List(items) => Type::List(items.kind.clone().into()),
    })
}

struct Local {
    name: Name,
    /// Unknown for a `var` that started as null.
    kind: Option<Type>,
    /// `None`: not given one yet.
    value: Option<Value>,
}

/// Where a value is kept.
enum Place {
    Local(usize),
    Field(usize),
    Item(Rc<Items>, usize, bool),
}

enum Flow {
    Next,
    Break,
    Continue,
    Return(Option<Value>),
}

struct Machine<'a> {
    script: &'a Script,
    job: &'a Job<'a>,
    /// The archive's files below its root, by lowercased path.
    files: HashMap<String, &'a String>,
    fields: Vec<Value>,
    /// The variables of all running functions; the current one's start at `frame`.
    locals: Vec<Local>,
    frame: usize,
    plugins: Option<Vec<(String, bool)>>,
    out: Vec<Instruction>,
    steps: u64,
    /// `steps` when the prompt was last asked whether to stop.
    looked: u64,
    memory: usize,
    depth: u32,
    line: u32,
}

impl<'a> Machine<'a> {
    fn refuse<T>(&self, what: impl Into<String>) -> Ran<T> {
        Err(Stop::Refused(Refusal { line: self.line, what: what.into() }))
    }

    fn wrong<T>(&self, wanted: &str, value: &Value) -> Ran<T> {
        self.refuse(format!("{} is used where {wanted} is needed", value.what()))
    }

    /// Count `n` units of work.
    fn work(&mut self, n: usize) -> Ran<()> {
        self.steps += 1 + n as u64 / 32;
        if self.steps > MAX_STEPS {
            return self.refuse("it runs too long");
        }
        if self.steps - self.looked > 4096 {
            self.looked = self.steps;
            if self.job.prompt.is_some_and(|p| p.stopped()) {
                return Err(Stop::Cancelled);
            }
        }
        Ok(())
    }

    /// Before `bytes` are used.
    fn take(&mut self, bytes: usize) -> Ran<()> {
        self.memory = self.memory.saturating_add(bytes);
        if self.memory > MAX_MEMORY {
            return self.refuse("it uses too much memory");
        }
        self.work(bytes)
    }

    fn text(&mut self, text: impl AsRef<str>) -> Ran<Value> {
        let text = text.as_ref();
        self.take(text.len() + VALUE)?;
        Ok(Value::Text(text.into()))
    }

    fn items(&mut self, kind: Type, values: Vec<Value>) -> Ran<Rc<Items>> {
        self.take((values.len() + 1) * VALUE)?;
        Ok(Rc::new(Items { kind, values: RefCell::new(values), changes: Cell::new(0) }))
    }

    fn texts(&mut self, texts: Vec<String>) -> Ran<Value> {
        let values = texts.iter().map(|t| self.text(t)).collect::<Ran<_>>()?;
        Ok(Value::Array(self.items(Type::Text, values)?))
    }

    fn fits(&self, kind: &Type, value: &Value) -> Ran<()> {
        let fits = match (kind, value) {
            (Type::Text | Type::Version | Type::Array(_) | Type::List(_), Value::Null) => true,
            (Type::Array(item), Value::Array(items)) | (Type::List(item), Value::List(items)) => **item == items.kind,
            _ => type_of(value).as_ref() == Some(kind),
        };
        if fits { Ok(()) } else { self.refuse(format!("{} is put where something else belongs", value.what())) }
    }

    // --- Statements ---

    fn call(&mut self, function: &'a Function, args: Vec<Value>) -> Ran<Option<Value>> {
        self.deeper()?;
        let (outer_frame, outer) = (self.frame, self.locals.len());
        for ((kind, name), value) in function.params.iter().zip(args) {
            self.fits(kind, &value)?;
            self.locals.push(Local { name: name.clone(), kind: Some(kind.clone()), value: Some(value) });
        }
        self.frame = outer;
        let flow = self.block(&function.body)?;
        self.locals.truncate(outer);
        self.frame = outer_frame;
        self.depth -= 1;
        self.line = function.line;
        match (flow, &function.result) {
            (Flow::Return(Some(value)), Some(kind)) => {
                self.fits(kind, &value)?;
                Ok(Some(value))
            }
            (Flow::Next | Flow::Return(None), None) => Ok(None),
            (Flow::Break | Flow::Continue, _) => self.refuse("a \"break\" or \"continue\" is outside a loop"),
            _ => self.refuse(format!("\"{}\" doesn't return what it should", function.name)),
        }
    }

    /// Every [`Machine::deeper`] that ends well takes one off `depth` again.
    fn deeper(&mut self) -> Ran<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.refuse("its functions call each other too deep");
        }
        self.work(0)
    }

    fn block(&mut self, stmts: &'a [Stmt]) -> Ran<Flow> {
        let outer = self.locals.len();
        let flow = self.in_order(stmts)?;
        self.locals.truncate(outer);
        Ok(flow)
    }

    fn in_order(&mut self, stmts: &'a [Stmt]) -> Ran<Flow> {
        for stmt in stmts {
            let flow = self.stmt(stmt)?;
            if !matches!(flow, Flow::Next) {
                return Ok(flow);
            }
        }
        Ok(Flow::Next)
    }

    fn stmt(&mut self, stmt: &'a Stmt) -> Ran<Flow> {
        self.line = stmt.line;
        self.deeper()?;
        let flow = match &stmt.kind {
            StmtKind::Block(stmts) => self.block(stmts)?,
            StmtKind::Local { kind, names, .. } => {
                for (name, value) in names {
                    let value = value.as_ref().map(|v| self.eval(v)).transpose()?;
                    let kind = match (kind, &value) {
                        (Some(kind), Some(value)) => {
                            self.fits(kind, value)?;
                            Some(kind.clone())
                        }
                        (Some(kind), None) => Some(kind.clone()),
                        (None, value) => value.as_ref().and_then(type_of),
                    };
                    self.take(VALUE)?;
                    self.locals.push(Local { name: name.clone(), kind, value });
                }
                Flow::Next
            }
            StmtKind::Eval(value) => {
                self.eval_or_void(value)?;
                Flow::Next
            }
            StmtKind::Assign { target, op, value } => {
                let place = self.place(target)?;
                let value = match op {
                    None => self.eval(value)?,
                    Some(op) => {
                        let old = self.get(&place)?;
                        let value = self.eval(value)?;
                        self.line = stmt.line;
                        self.binary(*op, old, value)?
                    }
                };
                self.put(&place, value)?;
                Flow::Next
            }
            StmtKind::If { branches, otherwise } => 'done: {
                for (test, body) in branches {
                    if self.test(test)? {
                        break 'done self.stmt(body)?;
                    }
                }
                match otherwise {
                    Some(body) => self.stmt(body)?,
                    None => Flow::Next,
                }
            }
            StmtKind::While { test, body } => {
                let mut flow = Flow::Next;
                while self.test(test)? {
                    if let Some(end) = after(self.stmt(body)?) {
                        flow = end;
                        break;
                    }
                }
                flow
            }
            StmtKind::DoWhile { body, test } => loop {
                if let Some(end) = after(self.stmt(body)?) {
                    break end;
                }
                if !self.test(test)? {
                    break Flow::Next;
                }
            },
            StmtKind::For { first, test, each, body } => {
                let outer = self.locals.len();
                self.in_order(first)?;
                let flow = loop {
                    if let Some(test) = test
                        && !self.test(test)?
                    {
                        break Flow::Next;
                    }
                    if let Some(end) = after(self.stmt(body)?) {
                        break end;
                    }
                    self.in_order(each)?;
                };
                self.locals.truncate(outer);
                flow
            }
            StmtKind::ForEach { kind, name, of, body } => self.for_each(kind.as_ref(), name, of, body)?,
            StmtKind::Switch { on, sections } => {
                let on = self.eval(on)?;
                let mut chosen = None;
                for (i, section) in sections.iter().enumerate() {
                    for label in section.labels.iter().flatten() {
                        let label = self.eval(label)?;
                        if chosen.is_none() && self.equal(&on, &label)? {
                            chosen = Some(i);
                        }
                    }
                }
                let chosen = chosen.or_else(|| sections.iter().position(|s| s.labels.iter().any(Option::is_none)));
                let flow = match chosen {
                    Some(i) => {
                        let outer = self.locals.len();
                        // The variables of the parts before it are in scope,
                        // without a value, and hide fields.
                        for stmt in sections[..i].iter().flat_map(|s| &s.body) {
                            if let StmtKind::Local { kind, names, .. } = &stmt.kind {
                                self.locals.extend(names.iter().map(|(name, _)| Local { name: name.clone(), kind: kind.clone(), value: None }));
                            }
                        }
                        let flow = self.in_order(&sections[i].body)?;
                        self.locals.truncate(outer);
                        flow
                    }
                    None => Flow::Break,
                };
                match flow {
                    Flow::Next => return self.refuse("a part of a \"switch\" doesn't end with \"break\""),
                    Flow::Break => Flow::Next,
                    flow => flow,
                }
            }
            StmtKind::Break => Flow::Break,
            StmtKind::Continue => Flow::Continue,
            StmtKind::Return(value) => Flow::Return(value.as_ref().map(|v| self.eval(v)).transpose()?),
        };
        self.depth -= 1;
        Ok(flow)
    }

    fn for_each(&mut self, kind: Option<&Type>, name: &Name, of: &'a Expr, body: &'a Stmt) -> Ran<Flow> {
        let of = self.eval(of)?;
        let (Value::Array(items) | Value::List(items)) = &of else { return self.wrong("an array or a list", &of) };
        let changes = items.changes.get();
        let mut i = 0;
        loop {
            if items.changes.get() != changes {
                return self.refuse("a list changed while a \"foreach\" went through it");
            }
            let Some(value) = items.values.borrow().get(i).cloned() else { return Ok(Flow::Next) };
            i += 1;
            if let Some(kind) = kind {
                self.fits(kind, &value)?;
            }
            let outer = self.locals.len();
            self.locals.push(Local { name: name.clone(), kind: Some(items.kind.clone()), value: Some(value) });
            let flow = self.stmt(body)?;
            self.locals.truncate(outer);
            if let Some(end) = after(flow) {
                return Ok(end);
            }
        }
    }

    fn test(&mut self, test: &'a Expr) -> Ran<bool> {
        match self.eval(test)? {
            Value::Bool(b) => Ok(b),
            other => self.wrong("a bool", &other),
        }
    }

    // --- Variables ---

    fn place(&mut self, target: &'a Expr) -> Ran<Place> {
        match &target.kind {
            ExprKind::Name(name) => Ok(self.find(name)),
            ExprKind::Index(list, index) => {
                let list = self.eval(list)?;
                let index = self.eval(index)?;
                self.line = target.line;
                let (items, is_list) = match list {
                    Value::Array(items) => (items, false),
                    Value::List(items) => (items, true),
                    other => return self.wrong("an array or a list", &other),
                };
                let index = self.index(&index, items.values.borrow().len())?;
                Ok(Place::Item(items, index, is_list))
            }
            _ => self.refuse("a value is given to something that isn't a variable"),
        }
    }

    /// A checked name's variable: the innermost one of the running function, else the field.
    fn find(&self, name: &Name) -> Place {
        match self.locals[self.frame..].iter().rposition(|l| l.name == *name) {
            Some(i) => Place::Local(self.frame + i),
            None => Place::Field(self.script.fields.iter().position(|f| f.name == *name).unwrap_or(usize::MAX)),
        }
    }

    fn get(&self, place: &Place) -> Ran<Value> {
        let value = match place {
            Place::Local(i) => match &self.locals[*i] {
                Local { value: Some(value), .. } => Some(value.clone()),
                Local { name, .. } => return self.refuse(format!("\"{name}\" is used before it has a value")),
            },
            Place::Field(i) => self.fields.get(*i).cloned(),
            Place::Item(items, i, _) => items.values.borrow().get(*i).cloned(),
        };
        match value {
            Some(value) => Ok(value),
            None => self.refuse("a variable isn't there"),
        }
    }

    fn put(&mut self, place: &Place, value: Value) -> Ran<()> {
        match place {
            Place::Local(i) => {
                if let Some(kind) = &self.locals[*i].kind {
                    self.fits(kind, &value)?;
                }
                self.locals[*i].value = Some(value);
            }
            Place::Field(i) => {
                let Some(field) = self.script.fields.get(*i) else { return self.refuse("a variable isn't there") };
                self.fits(&field.kind, &value)?;
                self.fields[*i] = value;
            }
            Place::Item(items, i, is_list) => {
                self.fits(&items.kind, &value)?;
                // The value may have been worked out by shortening the list.
                let mut values = items.values.borrow_mut();
                let Some(slot) = values.get_mut(*i) else { return self.refuse(format!("there is no item {i}")) };
                *slot = value;
                if *is_list {
                    items.changes.set(items.changes.get().wrapping_add(1));
                }
            }
        }
        Ok(())
    }

    fn index(&self, index: &Value, len: usize) -> Ran<usize> {
        match index {
            Value::Int(i) => match usize::try_from(*i).ok().filter(|i| *i < len) {
                Some(i) => Ok(i),
                None => self.refuse(format!("there is no item {i} (of {len})")),
            },
            other => self.wrong("a number", other),
        }
    }

    // --- Expressions ---

    fn eval(&mut self, expr: &'a Expr) -> Ran<Value> {
        match self.eval_or_void(expr)? {
            Some(value) => Ok(value),
            None => self.refuse("a function that returns nothing is used as a value"),
        }
    }

    fn eval_all(&mut self, exprs: &'a [Expr]) -> Ran<Vec<Value>> {
        exprs.iter().map(|e| self.eval(e)).collect()
    }

    fn eval_or_void(&mut self, expr: &'a Expr) -> Ran<Option<Value>> {
        self.line = expr.line;
        self.deeper()?;
        let value = match &expr.kind {
            ExprKind::Null => Value::Null,
            ExprKind::Bool(b) => Value::Bool(*b),
            ExprKind::Int(n) => Value::Int(*n),
            ExprKind::Char(c) => Value::Char(*c),
            ExprKind::Text(t) => Value::Text(t.clone()),
            ExprKind::Name(name) => self.get(&self.find(name))?,
            ExprKind::Static(class, name) => match class {
                Class::Enum(e) => Value::Enum(*e, e.members().iter().position(|m| *m == &**name).expect("checked")),
                Class::Environment => self.text("\r\n")?,
                _ => self.text("")?,
            },
            ExprKind::Member(of, name) => {
                let of = self.eval(of)?;
                self.line = expr.line;
                self.member(&of, name)?
            }
            ExprKind::Index(list, index) => {
                let list = self.eval(list)?;
                let index = self.eval(index)?;
                self.line = expr.line;
                match &list {
                    Value::Array(items) | Value::List(items) => {
                        let values = items.values.borrow();
                        values[self.index(&index, values.len())?].clone()
                    }
                    Value::Text(text) => {
                        self.work(text.len())?;
                        let units: Vec<u16> = text.encode_utf16().collect();
                        let unit = units[self.index(&index, units.len())?];
                        match char::from_u32(unit.into()) {
                            Some(c) => Value::Char(c),
                            None => return self.refuse("half a character is used"),
                        }
                    }
                    other => return self.wrong("an array, a list or a text", other),
                }
            }
            ExprKind::Array { item, size, items } => self.array(expr.line, item.as_ref(), size.as_deref(), items.as_deref())?,
            ExprKind::List { item, from, items } => {
                let mut values = match from {
                    None => Vec::new(),
                    Some(from) => match self.eval(from)? {
                        Value::Array(from) | Value::List(from) if from.kind == *item => {
                            self.take(from.values.borrow().len() * VALUE)?;
                            from.values.borrow().clone()
                        }
                        // `new List<T>(capacity)`.
                        Value::Int(n) if n >= 0 => Vec::new(),
                        other => return self.wrong("an array or a list", &other),
                    },
                };
                values.extend(self.eval_all(items)?);
                self.line = expr.line;
                for value in &values {
                    self.fits(item, value)?;
                }
                Value::List(self.items(item.clone(), values)?)
            }
            ExprKind::New(kind, args) => {
                let args = self.eval_all(args)?;
                self.line = expr.line;
                self.creation(kind, &args)?
            }
            ExprKind::Not(value) => Value::Bool(!self.test(value)?),
            ExprKind::Negate(value) => match self.eval(value)? {
                Value::Int(n) => Value::Int(n.wrapping_neg()),
                other => return self.wrong("a number", &other),
            },
            ExprKind::Binary(Op::And, a, b) => Value::Bool(self.test(a)? && self.test(b)?),
            ExprKind::Binary(Op::Or, a, b) => Value::Bool(self.test(a)? || self.test(b)?),
            ExprKind::Binary(Op::Coalesce, a, b) => match self.eval(a)? {
                Value::Null => self.eval(b)?,
                value => value,
            },
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.eval(a)?, self.eval(b)?);
                self.line = expr.line;
                self.binary(*op, a, b)?
            }
            ExprKind::Choose(test, yes, no) => {
                let chosen = if self.test(test)? { yes } else { no };
                self.eval(chosen)?
            }
            ExprKind::Step { target, by, after } => {
                let place = self.place(target)?;
                let old = match self.get(&place)? {
                    Value::Int(n) => n,
                    other => return self.wrong("a number", &other),
                };
                let new = old.wrapping_add(*by);
                self.put(&place, Value::Int(new))?;
                Value::Int(if *after { old } else { new })
            }
            ExprKind::StaticCall(class, name, args) => {
                let args = self.eval_all(args)?;
                self.line = expr.line;
                self.static_call(*class, name, &args)?
            }
            ExprKind::Call(name, args) => {
                let args = self.eval_all(args)?;
                self.line = expr.line;
                let own = self.script.functions.iter().find(|f| f.name == *name);
                let value = match own {
                    Some(function) => self.call(function, args)?,
                    None => self.api(name, &args)?,
                };
                self.line = expr.line;
                self.depth -= 1;
                return Ok(value);
            }
            ExprKind::MethodCall(of, name, args) => {
                let of = self.eval(of)?;
                let args = self.eval_all(args)?;
                self.line = expr.line;
                let value = match &of {
                    Value::List(items) => self.list_method(items, name, &args)?,
                    _ => Some(self.method(&of, name, &args)?),
                };
                self.depth -= 1;
                return Ok(value);
            }
        };
        self.depth -= 1;
        Ok(Some(value))
    }

    fn array(&mut self, line: u32, item: Option<&Type>, size: Option<&'a Expr>, items: Option<&'a [Expr]>) -> Ran<Value> {
        let size = match size.map(|s| self.eval(s)).transpose()? {
            None => None,
            Some(Value::Int(n)) if n >= 0 => Some(n as usize),
            Some(Value::Int(_)) => return self.refuse("an array has less than no items"),
            Some(other) => return self.wrong("a number", &other),
        };
        let values = match items {
            Some(items) => {
                let values = self.eval_all(items)?;
                if size.is_some_and(|n| n != values.len()) {
                    return self.refuse("an array doesn't have as many items as it says");
                }
                values
            }
            None => {
                let (n, start) = (size.unwrap_or(0), item.map_or(Value::Null, default));
                self.take(n.saturating_mul(VALUE))?;
                vec![start; n]
            }
        };
        self.line = line;
        let Some(kind) = item.cloned().or_else(|| values.iter().find_map(type_of)) else {
            return self.refuse("an array has no type");
        };
        for value in values.iter().take(if items.is_some() { usize::MAX } else { 0 }) {
            self.fits(&kind, value)?;
        }
        Ok(Value::Array(self.items(kind, values)?))
    }

    fn creation(&mut self, kind: &Type, args: &[Value]) -> Ran<Value> {
        self.take(VALUE * 4)?;
        match (kind, args) {
            (Type::SelectOption, []) => Ok(default(kind)),
            (Type::SelectOption, [item, preview, description]) => {
                for text in args {
                    self.fits(&Type::Text, text)?;
                }
                let option = SelectOption { item: item.clone(), preview: preview.clone(), description: description.clone() };
                Ok(Value::Option(Rc::new(option)))
            }
            (Type::Version, [Value::Text(text)]) => self.version(text),
            (Type::Version, [_, _] | [_, _, _] | [_, _, _, _]) => {
                let mut parts = [-1; 4];
                for (part, arg) in parts.iter_mut().zip(args) {
                    match arg {
                        Value::Int(n) if *n >= 0 => *part = *n,
                        other => return self.wrong("a version's number", other),
                    }
                }
                Ok(Value::Version(parts))
            }
            _ => self.refuse("something is made with the wrong values"),
        }
    }

    fn version(&self, text: &str) -> Ran<Value> {
        let numbers: Option<Vec<i32>> =
            text.split('.').map(|n| n.trim().parse().ok().filter(|v| *v >= 0 && !n.contains('+'))).collect();
        match numbers {
            Some(n) if (2..=4).contains(&n.len()) => {
                let mut parts = [-1; 4];
                parts[..n.len()].copy_from_slice(&n);
                Ok(Value::Version(parts))
            }
            _ => self.refuse(format!("\"{}\" isn't a version", short(text))),
        }
    }

    /// `x` as `"" + x` shows it.
    fn shown(&self, value: &Value) -> Ran<String> {
        Ok(match value {
            Value::Null => String::new(),
            Value::Bool(b) => if *b { "True" } else { "False" }.into(),
            Value::Int(n) => n.to_string(),
            Value::Char(c) => c.to_string(),
            Value::Text(t) => t.to_string(),
            Value::Version(parts) => parts.iter().take_while(|n| **n >= 0).map(i32::to_string).collect::<Vec<_>>().join("."),
            Value::Enum(e, i) => e.members()[*i].into(),
            other => return self.wrong("a text", other),
        })
    }

    fn equal(&mut self, a: &Value, b: &Value) -> Ran<bool> {
        Ok(match (a, b) {
            (Value::Null, Value::Null) => true,
            (Value::Null, Value::Text(_) | Value::Version(_) | Value::Array(_) | Value::List(_))
            | (Value::Text(_) | Value::Version(_) | Value::Array(_) | Value::List(_), Value::Null) => false,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Int(a), Value::Int(b)) => a == b,
            (Value::Char(a), Value::Char(b)) => a == b,
            (Value::Text(a), Value::Text(b)) => {
                self.work(a.len())?;
                a == b
            }
            (Value::Version(a), Value::Version(b)) => a == b,
            (Value::Enum(e, a), Value::Enum(f, b)) if e == f => a == b,
            (Value::Array(a), Value::Array(b)) | (Value::List(a), Value::List(b)) if a.kind == b.kind => Rc::ptr_eq(a, b),
            _ => return self.refuse(format!("two kinds of things are compared: {} and {}", a.what(), b.what())),
        })
    }

    fn binary(&mut self, op: Op, a: Value, b: Value) -> Ran<Value> {
        self.work(0)?;
        let ordered = |o: Ordering| match op {
            Op::Less => o.is_lt(),
            Op::LessEqual => o.is_le(),
            Op::Greater => o.is_gt(),
            _ => o.is_ge(),
        };
        Ok(match (op, &a, &b) {
            (Op::Equal, ..) => Value::Bool(self.equal(&a, &b)?),
            (Op::NotEqual, ..) => Value::Bool(!self.equal(&a, &b)?),
            (Op::Less | Op::LessEqual | Op::Greater | Op::GreaterEqual, ..) => Value::Bool(ordered(match (&a, &b) {
                (Value::Int(a), Value::Int(b)) => a.cmp(b),
                (Value::Char(a), Value::Char(b)) => a.cmp(b),
                (Value::Version(a), Value::Version(b)) => a.cmp(b),
                _ => return self.refuse(format!("{} and {} have no order", a.what(), b.what())),
            })),
            (Op::Add, Value::Int(a), Value::Int(b)) => Value::Int(a.wrapping_add(*b)),
            (Op::Add, Value::Text(_) | Value::Null, _) | (Op::Add, _, Value::Text(_) | Value::Null) => {
                let (a, b) = (self.shown(&a)?, self.shown(&b)?);
                self.take(a.len() + b.len())?;
                self.text(a + &b)?
            }
            (Op::Subtract, Value::Int(a), Value::Int(b)) => Value::Int(a.wrapping_sub(*b)),
            (Op::Multiply, Value::Int(a), Value::Int(b)) => Value::Int(a.wrapping_mul(*b)),
            (Op::Divide | Op::Remainder, Value::Int(_), Value::Int(0)) => return self.refuse("a number is divided by zero"),
            (Op::Divide | Op::Remainder, Value::Int(a), Value::Int(b)) => {
                match if op == Op::Divide { a.checked_div(*b) } else { a.checked_rem(*b) } {
                    Some(n) => Value::Int(n),
                    None => return self.refuse("a number gets too big"),
                }
            }
            (Op::BitAnd, Value::Int(a), Value::Int(b)) => Value::Int(a & b),
            (Op::BitOr, Value::Int(a), Value::Int(b)) => Value::Int(a | b),
            (Op::BitXor, Value::Int(a), Value::Int(b)) => Value::Int(a ^ b),
            (Op::BitAnd, Value::Bool(a), Value::Bool(b)) => Value::Bool(a & b),
            (Op::BitOr, Value::Bool(a), Value::Bool(b)) => Value::Bool(a | b),
            (Op::BitXor, Value::Bool(a), Value::Bool(b)) => Value::Bool(a ^ b),
            _ => return self.refuse(format!("{} and {} can't be worked out together", a.what(), b.what())),
        })
    }

    // --- Members ---

    fn member(&mut self, of: &Value, name: &str) -> Ran<Value> {
        let int = |n: usize| Value::Int(n.try_into().unwrap_or(i32::MAX));
        Ok(match (of, name) {
            (Value::Text(text), "Length") => {
                self.work(text.len())?;
                int(text.encode_utf16().count())
            }
            (Value::Array(items), "Length") | (Value::List(items), "Count") => int(items.values.borrow().len()),
            (Value::Version(parts), "Major") => Value::Int(parts[0]),
            (Value::Version(parts), "Minor") => Value::Int(parts[1]),
            (Value::Version(parts), "Build") => Value::Int(parts[2]),
            (Value::Version(parts), "Revision") => Value::Int(parts[3]),
            (Value::Option(option), "Item") => option.item.clone(),
            (Value::Option(option), "Preview") => option.preview.clone(),
            (Value::Option(option), "Desc") => option.description.clone(),
            _ => return self.refuse(format!("{} has no \"{name}\"", of.what())),
        })
    }

    fn arg(&self, value: &Value) -> Ran<Name> {
        match value {
            Value::Text(text) => Ok(text.clone()),
            other => self.wrong("a text", other),
        }
    }

    /// Does this `StringComparison` ignore case?
    fn ignores_case(&self, how: Option<&Value>) -> Ran<bool> {
        match how {
            None => Ok(false),
            Some(Value::Enum(Enum::StringComparison, i)) => Ok(i % 2 == 1),
            Some(other) => self.wrong("a StringComparison", other),
        }
    }

    fn method(&mut self, of: &Value, name: &str, args: &[Value]) -> Ran<Value> {
        match (of, name, args) {
            (Value::Text(text), ..) => self.text_method(&text.clone(), name, args),
            (Value::Array(items), "Contains", [wanted]) => Ok(Value::Bool(self.position(items, wanted)?.is_some())),
            (Value::Version(a), "CompareTo", [Value::Version(b)]) => Ok(Value::Int(a.cmp(b) as i32)),
            (Value::Version(_) | Value::Int(_) | Value::Bool(_) | Value::Char(_) | Value::Enum(..), "Equals", [other]) => {
                Ok(Value::Bool(self.equal(of, other)?))
            }
            (Value::Version(_) | Value::Int(_) | Value::Bool(_) | Value::Char(_) | Value::Enum(..), "ToString", []) => {
                let text = self.shown(of)?;
                self.text(text)
            }
            _ => self.refuse(format!("{} has no \"{name}\"", of.what())),
        }
    }

    fn text_method(&mut self, text: &Name, name: &str, args: &[Value]) -> Ran<Value> {
        self.work(text.len())?;
        match (name, args) {
            ("ToString", []) => Ok(Value::Text(text.clone())),
            ("ToLower" | "ToLowerInvariant", []) => self.text(lower(text)),
            ("ToUpper" | "ToUpperInvariant", []) => self.text(text.chars().map(|c| single(c, c.to_uppercase())).collect::<String>()),
            ("Trim", []) => self.text(text.trim()),
            ("TrimStart", []) => self.text(text.trim_start()),
            ("TrimEnd", []) => self.text(text.trim_end()),
            ("Contains", [part]) => Ok(Value::Bool(text.contains(&*self.arg(part)?))),
            ("Equals", [Value::Null, ..]) => Ok(Value::Bool(false)),
            ("Equals" | "StartsWith" | "EndsWith", [other, rest @ ..]) => {
                let (mut a, mut b) = (text.to_string(), self.arg(other)?.to_string());
                self.work(b.len())?;
                if self.ignores_case(rest.first())? {
                    (a, b) = (lower(&a), lower(&b));
                }
                Ok(Value::Bool(match name {
                    "Equals" => a == b,
                    "StartsWith" => a.starts_with(&b),
                    _ => a.ends_with(&b),
                }))
            }
            ("IndexOf" | "LastIndexOf", [part, rest @ ..]) => {
                let part = match part {
                    Value::Char(c) => c.to_string(),
                    other => self.arg(other)?.to_string(),
                };
                let from = match (name, rest) {
                    ("IndexOf", [Value::Int(from)]) => self.cut(text, *from)?,
                    _ => 0,
                };
                let ignore = !matches!(rest, [Value::Int(_)] if name == "IndexOf") && self.ignores_case(rest.first())?;
                if name == "LastIndexOf" && part.is_empty() {
                    return self.refuse("\"LastIndexOf\" looks for an empty text");
                }
                let (a, b) = if ignore { (lower(text), lower(&part)) } else { (text.to_string(), part) };
                let found = if name == "IndexOf" { a[from..].find(&b).map(|i| from + i) } else { a.rfind(&b) };
                // In .NET's units; ignoring case keeps the number of characters.
                let units = found.map(|i| text.chars().take(a[..i].chars().count()).map(char::len_utf16).sum::<usize>());
                Ok(Value::Int(units.map_or(-1, |n| n as i32)))
            }
            ("Replace", [old, new]) => {
                let (old, new) = match (old, new) {
                    (Value::Char(a), Value::Char(b)) => (a.to_string(), b.to_string()),
                    (a, Value::Null) => (self.arg(a)?.to_string(), String::new()),
                    (a, b) => (self.arg(a)?.to_string(), self.arg(b)?.to_string()),
                };
                if old.is_empty() {
                    return self.refuse("\"Replace\" looks for an empty text");
                }
                let found = text.matches(old.as_str()).count();
                self.take(found.saturating_mul(new.len()))?;
                self.text(text.replace(&old, &new))
            }
            ("Substring", [Value::Int(start)]) => {
                let start = self.cut(text, *start)?;
                self.text(&text[start..])
            }
            ("Substring", [Value::Int(start), Value::Int(length)]) => {
                let end = self.cut(text, start.saturating_add(*length))?;
                let start = self.cut(text, *start)?;
                match text.get(start..end) {
                    Some(part) => self.text(part),
                    None => self.refuse("\"Substring\" is outside the text"),
                }
            }
            ("Split", args) => {
                let (seps, options) = match args {
                    [seps @ .., Value::Enum(Enum::StringSplitOptions, i)] => (seps, *i),
                    seps => (seps, 0),
                };
                let mut chars = Vec::new();
                for sep in seps {
                    match sep {
                        Value::Char(c) => chars.push(*c),
                        Value::Array(items) if items.kind == Type::Char && seps.len() == 1 => {
                            chars.extend(items.values.borrow().iter().filter_map(|v| if let Value::Char(c) = v { Some(*c) } else { None }));
                        }
                        other => return self.wrong("a character", other),
                    }
                }
                if chars.is_empty() {
                    return self.refuse("\"Split\" is used without a character");
                }
                self.work(text.len().saturating_mul(chars.len()))?;
                let count = text.matches(chars.as_slice()).count();
                self.take(count * VALUE)?;
                let parts = text.split(chars.as_slice()).filter(|p| options == 0 || !p.is_empty()).map(String::from).collect();
                self.texts(parts)
            }
            _ => self.refuse(format!("a text has no such \"{name}\"")),
        }
    }

    /// Where the .NET index `at` is in `text`.
    fn cut(&self, text: &str, at: i32) -> Ran<usize> {
        let mut units = 0;
        for (i, c) in text.char_indices().chain([(text.len(), '\0')]) {
            if units == i64::from(at) {
                return Ok(i);
            }
            units += c.len_utf16() as i64;
        }
        self.refuse(format!("\"Substring\" or \"IndexOf\" is outside the text ({at})"))
    }

    fn position(&mut self, items: &Items, wanted: &Value) -> Ran<Option<usize>> {
        self.fits(&items.kind, wanted)?;
        let values = items.values.borrow();
        self.work(values.len() * 32)?;
        for (i, value) in values.iter().enumerate() {
            if self.equal(value, wanted)? {
                return Ok(Some(i));
            }
        }
        Ok(None)
    }

    fn list_method(&mut self, items: &Rc<Items>, name: &str, args: &[Value]) -> Ran<Option<Value>> {
        let len = items.values.borrow().len();
        self.work(len)?;
        let changed = || items.changes.set(items.changes.get().wrapping_add(1));
        match (name, args) {
            ("Add", [value]) => {
                self.fits(&items.kind, value)?;
                self.take(VALUE)?;
                items.values.borrow_mut().push(value.clone());
                changed();
                Ok(None)
            }
            ("AddRange", [Value::Array(more) | Value::List(more)]) if more.kind == items.kind => {
                let more = more.values.borrow().clone();
                self.take(more.len() * VALUE)?;
                items.values.borrow_mut().extend(more);
                changed();
                Ok(None)
            }
            ("Insert", [Value::Int(at), value]) => {
                self.fits(&items.kind, value)?;
                self.take(VALUE)?;
                let at = self.index(&Value::Int(*at), len + 1)?;
                items.values.borrow_mut().insert(at, value.clone());
                changed();
                Ok(None)
            }
            ("Remove", [value]) => {
                let at = self.position(items, value)?;
                if let Some(at) = at {
                    items.values.borrow_mut().remove(at);
                    changed();
                }
                Ok(Some(Value::Bool(at.is_some())))
            }
            ("RemoveAt", [at]) => {
                let at = self.index(at, len)?;
                items.values.borrow_mut().remove(at);
                changed();
                Ok(None)
            }
            ("Clear", []) => {
                items.values.borrow_mut().clear();
                changed();
                Ok(None)
            }
            ("Contains", [value]) => Ok(Some(Value::Bool(self.position(items, value)?.is_some()))),
            ("IndexOf", [value]) => Ok(Some(Value::Int(self.position(items, value)?.map_or(-1, |i| i as i32)))),
            ("ToArray", []) => {
                self.take(len * VALUE)?;
                let values = items.values.borrow().clone();
                Ok(Some(Value::Array(self.items(items.kind.clone(), values)?)))
            }
            _ => self.refuse(format!("a list has no such \"{name}\"")),
        }
    }

    fn static_call(&mut self, class: Class, name: &str, args: &[Value]) -> Ran<Value> {
        match (class, name, args) {
            (Class::String, "IsNullOrEmpty", [value]) => match value {
                Value::Null => Ok(Value::Bool(true)),
                other => Ok(Value::Bool(self.arg(other)?.is_empty())),
            },
            (Class::String, "Join", [sep, Value::Array(items)]) if items.kind == Type::Text => {
                let sep = if let Value::Null = sep { "".into() } else { self.arg(sep)? };
                let mut out = String::new();
                for (i, value) in items.values.borrow().iter().enumerate() {
                    let part = self.shown(value)?;
                    self.take(part.len() + sep.len())?;
                    if i > 0 {
                        out.push_str(&sep);
                    }
                    out.push_str(&part);
                }
                self.text(out)
            }
            (Class::String, "Format", [format, args @ ..]) => {
                let format = self.arg(format)?;
                self.format(&format, args)
            }
            (Class::Array, "IndexOf", [Value::Array(items), wanted]) => Ok(Value::Int(self.position(items, wanted)?.map_or(-1, |i| i as i32))),
            (Class::Path, _, [path, rest @ ..]) => {
                let path = self.arg(path)?;
                self.work(path.len())?;
                self.path(name, &path, rest)
            }
            _ => self.refuse(format!("\"{name}\" is used with the wrong values")),
        }
    }

    /// `string.Format` with plain `{0}` places.
    fn format(&mut self, format: &str, args: &[Value]) -> Ran<Value> {
        let mut out = String::new();
        let mut rest = format;
        while let Some(at) = rest.find(['{', '}']) {
            self.take(at)?;
            out.push_str(&rest[..at]);
            let brace = &rest[at..at + 1];
            rest = &rest[at + 1..];
            if let Some(after) = rest.strip_prefix(brace) {
                out.push_str(brace);
                rest = after;
                continue;
            }
            let place = rest.split_once('}').filter(|_| brace == "{");
            let value = place.and_then(|(n, _)| args.get(n.parse::<usize>().ok()?));
            let (Some((_, after)), Some(value)) = (place, value) else {
                return self.refuse(format!("\"{}\" can't be filled in", short(format)));
            };
            let shown = self.shown(value)?;
            self.take(shown.len())?;
            out.push_str(&shown);
            rest = after;
        }
        out.push_str(rest);
        self.text(out)
    }

    /// `System.IO.Path`: only the texts are looked at. Windows' separators.
    fn path(&mut self, name: &str, path: &str, rest: &[Value]) -> Ran<Value> {
        let file = path.rsplit(['/', '\\', ':']).next().unwrap_or_default();
        let dot = file.rfind('.').unwrap_or(file.len());
        match (name, rest) {
            ("GetFileName", []) => self.text(file),
            ("GetFileNameWithoutExtension", []) => self.text(&file[..dot]),
            // A dot at the end is no extension.
            ("GetExtension", []) => self.text(if dot + 1 < file.len() { &file[dot..] } else { "" }),
            ("GetDirectoryName", []) if !path.is_empty() && !path.starts_with(['/', '\\']) && !path.contains(':') => {
                let folder = path[..path.len() - file.len()].trim_end_matches(['/', '\\']);
                self.text(folder.split(['/', '\\']).filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\\"))
            }
            ("Combine", [second]) => {
                let second = self.arg(second)?;
                if second.starts_with(['/', '\\']) || second.contains(':') || path.contains(':') {
                    return self.refuse(format!("the path \"{}\" isn't inside a folder", short(&second)));
                }
                self.take(path.len() + second.len())?;
                match path.is_empty() || second.is_empty() || path.ends_with(['/', '\\']) {
                    true => self.text(format!("{path}{second}")),
                    false => self.text(format!("{path}\\{second}")),
                }
            }
            _ => self.refuse(format!("the path \"{}\" isn't inside a folder", short(path))),
        }
    }

    // --- The script API ---

    fn api(&mut self, name: &str, args: &[Value]) -> Ran<Option<Value>> {
        let yes = Some(Value::Bool(true));
        match (name, args) {
            ("PerformBasicInstall", []) => {
                for file in self.mod_files() {
                    self.install(&file, &file)?;
                }
                Ok(yes)
            }
            ("CopyDataFile" | "InstallFileFromMod" | "InstallFileFromFomod", [from, to @ ..]) => {
                let from = self.arg(from)?;
                let to = to.first().map(|to| self.arg(to)).transpose()?;
                self.install(&from, to.as_deref().unwrap_or(from.trim()))?;
                Ok(yes)
            }
            ("GetModFileList" | "GetFomodFileList", []) => {
                self.work(self.files.len() * 64)?;
                let files = self.mod_files();
                self.texts(files).map(Some)
            }
            ("DataFileExists", [path]) => {
                let path = self.arg(path)?;
                let Some(name) = plugin_name(&path) else { return Ok(other_game_file(self.line, short(&path))?) };
                let there = self.plugins()?.iter().any(|(p, _)| p.eq_ignore_ascii_case(name));
                Ok(Some(Value::Bool(there)))
            }
            // Lowercased, as upstream's plugin ids are.
            ("GetAllPlugins" | "GetActivePlugins", []) => {
                let all = name == "GetAllPlugins";
                let names = self.plugins()?.iter().filter(|(_, active)| all || *active).map(|(p, _)| p.to_lowercase()).collect();
                self.texts(names).map(Some)
            }
            ("SetPluginActivation", [plugin, Value::Bool(_)]) => {
                // Upstream leaves it to the deployment, which activates a new mod's plugin.
                self.arg(plugin)?;
                Ok(None)
            }
            // Not a mod installer's job, says upstream.
            ("SetLoadOrder", [Value::Array(items)] | [Value::Array(items), Value::Int(_)]) if items.kind == Type::Int => Ok(None),
            ("SetPluginOrderIndex", [plugin, Value::Int(_)]) => {
                let plugin = self.arg(plugin)?;
                let message = format!("The installer wanted a place in the load order for \"{}\". Set it on the Plugins page.", short(&plugin));
                self.note(message.len(), Instruction::Error { message, fatal: false })?;
                Ok(None)
            }
            ("GetGameVersion" | "GetFalloutVersion", []) => match self.job.game.version() {
                Some(version) => self.version(&version).map(Some),
                None => self.refuse("it asks for the game's version, which can't be read"),
            },
            // Upstream gives the game's version for all of these; the script means the extender's.
            ("GetFoseVersion" | "GetNvseVersion" | "GetSkseVersion", []) => match self.job.game.loader(&name[3..7].to_lowercase()) {
                Loader::Missing => Ok(Some(Value::Null)),
                Loader::Version(version) => self.version(&version).map(Some),
                Loader::Unreadable => self.refuse("it asks for the script extender's version, which can't be read"),
            },
            ("GetModManagerVersion" | "GetFommVersion", []) => self.version(MANAGER_VERSION).map(Some),
            ("ScriptExtenderPresent", []) => Ok(Some(Value::Bool(self.job.game.extender_present()))),
            // A function that fails ends the script here.
            ("GetLastError", []) => Ok(Some(Value::Null)),
            ("EditIni", [file, section, key, value]) => self.edit_ini([file, section, key, value]),
            ("EditFalloutINI", [section, key, value, Value::Bool(_)]) => {
                self.edit_ini([&Value::Text("fallout.ini".into()), section, key, value])
            }
            ("MessageBox", [text, rest @ ..]) => self.message_box(text, rest),
            ("Select", [Value::Array(options), title, Value::Bool(many)]) if options.kind == Type::SelectOption => {
                let options: Vec<[Value; 3]> = options
                    .values
                    .borrow()
                    .iter()
                    .filter_map(|v| if let Value::Option(o) = v { Some([o.item.clone(), o.preview.clone(), o.description.clone()]) } else { None })
                    .collect();
                self.select(options, title, *many)
            }
            ("Select", [Value::Array(items), previews, descriptions, title, Value::Bool(many)]) if items.kind == Type::Text => {
                let mut columns = Vec::new();
                for column in [previews, descriptions] {
                    self.fits(&Type::Array(Type::Text.into()), column)?;
                    columns.push(if let Value::Array(c) = column { c.values.borrow().clone() } else { Vec::new() });
                }
                let cell = |column: &Vec<Value>, i: usize| column.get(i).cloned().unwrap_or(Value::Null);
                let items = items.values.borrow().clone();
                let options = items.into_iter().enumerate().map(|(i, item)| [item, cell(&columns[0], i), cell(&columns[1], i)]).collect();
                self.select(options, title, *many)
            }
            _ => self.refuse(format!("\"{name}\" is used with the wrong values")),
        }
    }

    fn note(&mut self, len: usize, instruction: Instruction) -> Ran<()> {
        self.take(len + 4 * VALUE)?;
        self.out.push(instruction);
        Ok(())
    }

    fn plugins(&mut self) -> Ran<&[(String, bool)]> {
        if self.plugins.is_none() {
            match self.job.game.plugins() {
                Ok(plugins) => self.plugins = Some(plugins),
                Err(e) => return self.refuse(format!("it asks for the plugins, which can't be read: {e:#}")),
            }
        }
        self.work(self.plugins.as_ref().map_or(0, |p| p.len() * 32))?;
        Ok(self.plugins.as_deref().unwrap_or_default())
    }

    /// The archive's files without its `fomod` folder, below the folder that
    /// has it. Upstream's list has the folders too, and with a folder around
    /// everything its paths don't fit `InstallFileFromMod`.
    fn mod_files(&self) -> Vec<String> {
        let below = self.job.files.iter().filter(|f| !paths::is_dir(f)).filter_map(|f| f.strip_prefix(self.job.root));
        below.filter(|f| !paths::starts_with_ci(f, "fomod")).map(String::from).collect()
    }

    /// Note down that the archive's file `from` is installed as `to` in the
    /// Data folder. Upstream only finds out later when there is no such file.
    fn install(&mut self, from: &str, to: &str) -> Ran<()> {
        self.work(from.len() + to.len())?;
        let source = self.clean(from)?;
        let Some(file) = self.files.get(&source.to_lowercase()).copied() else {
            let folder = format!("{}/", source.to_lowercase());
            self.work(self.files.len() * 32)?;
            return match self.files.keys().any(|f| f.starts_with(&folder)) {
                true => self.refuse(format!("it installs \"{}\", which is a folder", short(from))),
                false => self.refuse(format!("it installs \"{}\", which isn't in the archive", short(from))),
            };
        };
        let target = self.clean(to)?;
        // The mod is the Data folder's content (upstream `pluginPath`).
        let target = if paths::starts_with_ci(&target, "data/") { &target["data/".len()..] } else { &target };
        if to.ends_with(['/', '\\']) || crate::fsops::confined_rel(target).is_none_or(|p| p.as_os_str().is_empty()) {
            return self.refuse(format!("it installs a file as \"{}\", which isn't a file in the Data folder", short(to)));
        }
        self.note(file.len() + target.len(), Instruction::Copy { source: file.clone(), destination: target.to_string() })
    }

    /// A path with `/`, without empty parts; `..` is refused.
    fn clean(&self, path: &str) -> Ran<String> {
        let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty() && *p != ".").collect();
        match parts.is_empty() || parts.contains(&"..") {
            true => self.refuse(format!("\"{}\" isn't a path in a mod", short(path))),
            false => Ok(parts.join("/")),
        }
    }

    fn edit_ini(&mut self, values: [&Value; 4]) -> Ran<Option<Value>> {
        let mut texts = Vec::new();
        for value in values {
            let text = self.arg(value)?.to_string();
            if text.contains(char::is_control) {
                return self.refuse("an INI setting has more than one line");
            }
            texts.push(text);
        }
        if texts[0].is_empty() || texts[0].contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|']) {
            return self.refuse(format!("it changes \"{}\", which isn't an INI file's name", short(&texts[0])));
        }
        let len = texts.iter().map(String::len).sum();
        let [destination, section, key, value] = <[String; 4]>::try_from(texts).expect("four");
        self.note(len, Instruction::IniEdit { destination, section, key, value })?;
        Ok(Some(Value::Bool(true)))
    }

    /// Windows' message box, with its buttons in its order.
    fn message_box(&mut self, text: &Value, rest: &[Value]) -> Ran<Option<Value>> {
        let title = match rest.first() {
            Some(title) => self.shown_text(title)?,
            None => String::new(),
        };
        let buttons: &[&str] = match rest.get(1) {
            None | Some(Value::Enum(Enum::MessageBoxButtons, 0)) => &["OK"],
            Some(Value::Enum(Enum::MessageBoxButtons, 1)) => &["OK", "Cancel"],
            Some(Value::Enum(Enum::MessageBoxButtons, 2)) => &["Abort", "Retry", "Ignore"],
            Some(Value::Enum(Enum::MessageBoxButtons, 3)) => &["Yes", "No", "Cancel"],
            Some(Value::Enum(Enum::MessageBoxButtons, 4)) => &["Yes", "No"],
            Some(Value::Enum(Enum::MessageBoxButtons, _)) => &["Retry", "Cancel"],
            Some(other) => return self.wrong("a MessageBoxButtons", other),
        };
        let text = self.shown_text(text)?;
        let clicked = match self.job.prompt {
            Some(prompt) => {
                let title = if title.trim().is_empty() { self.job.mod_name.to_string() } else { title };
                Question::new(QuestionKind::Info, title, text, buttons).ask(prompt, self.job.mod_name).ok_or(Stop::Cancelled)?
            }
            // A notice with one button has one answer.
            None if buttons.len() == 1 => {
                tracing::info!(mod_name = self.job.mod_name, "the installer says: {}", short(&text));
                buttons[0].to_string()
            }
            None => return self.refuse("it asks a question, and there is no window to ask in"),
        };
        let answer = Enum::DialogResult.members().iter().position(|m| *m == clicked).expect("a button's name");
        Ok(rest.get(1).map(|_| Value::Enum(Enum::DialogResult, answer)))
    }

    /// A text to show, with plain line breaks; null is empty.
    fn shown_text(&self, value: &Value) -> Ran<String> {
        self.fits(&Type::Text, value)?;
        Ok(self.shown(value)?.replace("\r\n", "\n"))
    }

    /// The installer dialog with one list. Upstream never finished this one.
    fn select(&mut self, options: Vec<[Value; 3]>, title: &Value, many: bool) -> Ran<Option<Value>> {
        let title = self.shown_text(title)?;
        let mut shown = Vec::new();
        for [item, preview, description] in &options {
            let picture = self.shown_text(preview)?.replace('\\', "/").to_lowercase();
            shown.push(PickOption {
                name: self.shown_text(item)?,
                description: self.shown_text(description)?,
                image: self.files.get(picture.trim_matches('/')).map(|f| f.to_string()),
            });
        }
        if shown.is_empty() {
            return self.refuse("it offers nothing to choose from");
        }
        let Some(prompt) = self.job.prompt else {
            return self.refuse("it asks a question, and there is no window to ask in");
        };
        let count = shown.len();
        let dialog = pick_dialog(self.job.mod_name, &title, shown, many, self.job.extracted);
        let choices = prompt.ask(self.job.mod_name, dialog).ok_or(Stop::Cancelled)?;
        let mut picked: Vec<i64> =
            choices.options.iter().flat_map(|s| &s.groups).flat_map(|g| &g.choices).map(|c| c.idx).filter(|i| (0..count as i64).contains(i)).collect();
        picked.sort_unstable();
        let picked = picked.into_iter().map(|i| Value::Int(i as i32)).collect();
        Ok(Some(Value::Array(self.items(Type::Int, picked)?)))
    }
}

/// What a loop does after its body: `Some` ends it.
fn after(flow: Flow) -> Option<Flow> {
    match flow {
        Flow::Next | Flow::Continue => None,
        Flow::Break => Some(Flow::Next),
        Flow::Return(value) => Some(Flow::Return(value)),
    }
}

/// `c` changed to another case when that is one character, as in .NET.
fn single(c: char, mut changed: impl Iterator<Item = char>) -> char {
    match (changed.next(), changed.next()) {
        (Some(new), None) => new,
        _ => c,
    }
}

fn lower(text: &str) -> String {
    text.chars().map(|c| single(c, c.to_lowercase())).collect()
}

/// The start of a text, for a message.
fn short(text: &str) -> &str {
    text.char_indices().nth(100).map_or(text, |(i, _)| &text[..i])
}
