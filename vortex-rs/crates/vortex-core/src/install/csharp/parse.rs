//! Reads `fomod/script.cs`: the part of C# that [`super::run`] knows.
//!
//! One class `Script : …BaseScript` with static fields and methods; the types
//! `bool`, `int`, `char`, `string`, `Version`, `SelectOption`, the dialog
//! enumerations, arrays and `List<T>` of them; and C#'s ordinary statements
//! and operators. Anything else is a [`Refusal`] that names it.

use std::rc::Rc;

pub(super) type Name = Rc<str>;

/// Why a script doesn't run: the line (0: the script as a whole) and what about it.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Refusal {
    pub line: u32,
    pub what: String,
}

pub(super) type Parsed<T> = Result<T, Refusal>;

pub(super) fn refuse<T>(line: u32, what: impl Into<String>) -> Parsed<T> {
    Err(Refusal { line, what: what.into() })
}

pub(super) fn unsupported<T>(line: u32, what: &str) -> Parsed<T> {
    refuse(line, format!("\"{what}\" isn't supported"))
}

/// The longest script read, in characters.
const MAX_SOURCE: usize = 512 * 1024;
/// How deep blocks and brackets may be nested, and an expression be chained.
const MAX_NESTING: usize = 100;
const MAX_DEPTH: u16 = 500;

/// The enumerations scripts may use; a value is its index here, as in .NET.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Enum {
    DialogResult,
    MessageBoxButtons,
    StringComparison,
    StringSplitOptions,
}

impl Enum {
    pub fn members(self) -> &'static [&'static str] {
        match self {
            Enum::DialogResult => &["None", "OK", "Cancel", "Abort", "Retry", "Ignore", "Yes", "No"],
            Enum::MessageBoxButtons => &["OK", "OKCancel", "AbortRetryIgnore", "YesNoCancel", "YesNo", "RetryCancel"],
            Enum::StringComparison => &[
                "CurrentCulture",
                "CurrentCultureIgnoreCase",
                "InvariantCulture",
                "InvariantCultureIgnoreCase",
                "Ordinal",
                "OrdinalIgnoreCase",
            ],
            Enum::StringSplitOptions => &["None", "RemoveEmptyEntries"],
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum Type {
    Bool,
    Int,
    Char,
    Text,
    Version,
    SelectOption,
    Enum(Enum),
    Array(Rc<Type>),
    List(Rc<Type>),
}

/// Classes whose static members scripts use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    String,
    Array,
    Path,
    Environment,
    Enum(Enum),
}

fn simple_type(word: &str) -> Option<Type> {
    Some(match word {
        "bool" | "Boolean" => Type::Bool,
        "int" | "Int32" => Type::Int,
        "char" | "Char" => Type::Char,
        "string" | "String" => Type::Text,
        "Version" => Type::Version,
        "SelectOption" => Type::SelectOption,
        "DialogResult" => Type::Enum(Enum::DialogResult),
        "MessageBoxButtons" => Type::Enum(Enum::MessageBoxButtons),
        "StringComparison" => Type::Enum(Enum::StringComparison),
        "StringSplitOptions" => Type::Enum(Enum::StringSplitOptions),
        _ => return None,
    })
}

fn class(word: &str) -> Option<Class> {
    Some(match word {
        "Array" => Class::Array,
        "Path" => Class::Path,
        "Environment" => Class::Environment,
        _ => match simple_type(word)? {
            Type::Text => Class::String,
            Type::Enum(e) => Class::Enum(e),
            _ => return None,
        },
    })
}

/// Is `word` the name of a type? Scripts can't give it to something else.
pub(super) fn is_type_name(word: &str) -> bool {
    word == "List" || class(word).is_some() || simple_type(word).is_some()
}

/// C#'s reserved words: never a name.
const KEYWORDS: &[&str] = &[
    "abstract", "as", "base", "bool", "break", "byte", "case", "catch", "char", "checked", "class", "const", "continue", "decimal",
    "default", "delegate", "do", "double", "else", "enum", "event", "explicit", "extern", "false", "finally", "fixed", "float", "for",
    "foreach", "goto", "if", "implicit", "in", "int", "interface", "internal", "is", "lock", "long", "namespace", "new", "null", "object",
    "operator", "out", "override", "params", "private", "protected", "public", "readonly", "ref", "return", "sbyte", "sealed", "short",
    "sizeof", "stackalloc", "static", "string", "struct", "switch", "this", "throw", "true", "try", "typeof", "uint", "ulong", "unchecked",
    "unsafe", "ushort", "using", "virtual", "void", "volatile", "while",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Op {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    Equal,
    NotEqual,
    BitAnd,
    BitXor,
    BitOr,
    And,
    Or,
    Coalesce,
}

/// Binary operators and how tightly they bind.
const BINARY: &[(&str, u8, Op)] = &[
    ("??", 1, Op::Coalesce),
    ("||", 2, Op::Or),
    ("&&", 3, Op::And),
    ("|", 4, Op::BitOr),
    ("^", 5, Op::BitXor),
    ("&", 6, Op::BitAnd),
    ("==", 7, Op::Equal),
    ("!=", 7, Op::NotEqual),
    ("<", 8, Op::Less),
    ("<=", 8, Op::LessEqual),
    (">", 8, Op::Greater),
    (">=", 8, Op::GreaterEqual),
    ("+", 9, Op::Add),
    ("-", 9, Op::Subtract),
    ("*", 10, Op::Multiply),
    ("/", 10, Op::Divide),
    ("%", 10, Op::Remainder),
];

const ASSIGN: &[(&str, Option<Op>)] = &[
    ("=", None),
    ("+=", Some(Op::Add)),
    ("-=", Some(Op::Subtract)),
    ("*=", Some(Op::Multiply)),
    ("/=", Some(Op::Divide)),
    ("%=", Some(Op::Remainder)),
    ("&=", Some(Op::BitAnd)),
    ("|=", Some(Op::BitOr)),
    ("^=", Some(Op::BitXor)),
];

/// Longest first. `>>` is two tokens, as in `List<List<int>>`.
const OPERATORS: &[&str] = &[
    "<<", "=>", "::", "->", "??", "&&", "||", "==", "!=", "<=", ">=", "++", "--", "+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "{", "}",
    "(", ")", "[", "]", ";", ",", ".", ":", "?", "+", "-", "*", "/", "%", "&", "|", "^", "!", "~", "=", "<", ">",
];

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(Name),
    Int(i32),
    Text(Name),
    Char(char),
    Op(&'static str),
    End,
}

#[derive(Debug)]
pub(super) struct Expr {
    pub line: u32,
    /// How many expressions are nested in this one.
    depth: u16,
    pub kind: ExprKind,
}

#[derive(Debug)]
pub(super) enum ExprKind {
    Null,
    Bool(bool),
    Int(i32),
    Char(char),
    Text(Name),
    Name(Name),
    /// `x.Length`.
    Member(Box<Expr>, Name),
    /// `string.Empty`, `DialogResult.Yes`.
    Static(Class, Name),
    /// A function of the script or of the script API.
    Call(Name, Vec<Expr>),
    StaticCall(Class, Name, Vec<Expr>),
    MethodCall(Box<Expr>, Name, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// `new T[size] { items }`; no `item`: `new[] { … }`.
    Array { item: Option<Type>, size: Option<Box<Expr>>, items: Option<Vec<Expr>> },
    /// `new List<T>(from) { items }`.
    List { item: Type, from: Option<Box<Expr>>, items: Vec<Expr> },
    New(Type, Vec<Expr>),
    Not(Box<Expr>),
    Negate(Box<Expr>),
    Binary(Op, Box<Expr>, Box<Expr>),
    Choose(Box<Expr>, Box<Expr>, Box<Expr>),
    /// `++x`, `x--`.
    Step { target: Box<Expr>, by: i32, after: bool },
}

impl Expr {
    pub fn children(&self) -> Vec<&Expr> {
        use ExprKind::*;
        match &self.kind {
            Null | Bool(_) | Int(_) | Char(_) | Text(_) | Name(_) | Static(..) => Vec::new(),
            Member(a, _) | Not(a) | Negate(a) => vec![a],
            Step { target, .. } => vec![target],
            Call(_, args) | StaticCall(_, _, args) | New(_, args) => args.iter().collect(),
            MethodCall(a, _, args) => std::iter::once(&**a).chain(args).collect(),
            Index(a, b) | Binary(_, a, b) => vec![a, b],
            Choose(a, b, c) => vec![a, b, c],
            Array { size, items, .. } => size.as_deref().into_iter().chain(items.iter().flatten()).collect(),
            List { from, items, .. } => from.as_deref().into_iter().chain(items).collect(),
        }
    }
}

#[derive(Debug)]
pub(super) struct Stmt {
    pub line: u32,
    pub kind: StmtKind,
}

#[derive(Debug)]
pub(super) enum StmtKind {
    Block(Vec<Stmt>),
    /// No type: `var`.
    Local { kind: Option<Type>, constant: bool, names: Vec<(Name, Option<Expr>)> },
    Eval(Expr),
    Assign { target: Expr, op: Option<Op>, value: Expr },
    If { branches: Vec<(Expr, Stmt)>, otherwise: Option<Box<Stmt>> },
    While { test: Expr, body: Box<Stmt> },
    DoWhile { body: Box<Stmt>, test: Expr },
    For { first: Vec<Stmt>, test: Option<Expr>, each: Vec<Stmt>, body: Box<Stmt> },
    ForEach { kind: Option<Type>, name: Name, of: Expr, body: Box<Stmt> },
    Switch { on: Expr, sections: Vec<Section> },
    Break,
    Continue,
    Return(Option<Expr>),
}

/// The `case` labels (none: `default`) and what follows them.
#[derive(Debug)]
pub(super) struct Section {
    pub labels: Vec<Option<Expr>>,
    pub body: Vec<Stmt>,
}

#[derive(Debug)]
pub(super) struct Field {
    pub line: u32,
    pub kind: Type,
    pub name: Name,
    pub constant: bool,
    pub value: Option<Expr>,
}

#[derive(Debug)]
pub(super) struct Function {
    pub line: u32,
    /// `None`: `void`.
    pub result: Option<Type>,
    pub name: Name,
    pub params: Vec<(Type, Name)>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Default)]
pub(super) struct Script {
    pub fields: Vec<Field>,
    pub functions: Vec<Function>,
}

/// Parse a script's text.
pub(super) fn parse(text: &str) -> Parsed<Script> {
    if text.chars().nth(MAX_SOURCE).is_some() {
        return refuse(0, "the script is too long");
    }
    let tokens = without_namespaces(tokens(text)?);
    Parser { tokens, at: 0, nesting: 0 }.script()
}

fn tokens(text: &str) -> Parsed<Vec<(Token, u32)>> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let (mut i, mut line) = (0, 1u32);
    // Only blanks on this line so far: `#region` may follow.
    let mut fresh = true;
    while let Some(&c) = chars.get(i) {
        let next = chars.get(i + 1).copied();
        match c {
            '\n' => {
                line += 1;
                fresh = true;
                i += 1;
                continue;
            }
            c if c.is_whitespace() || c == '\u{feff}' => {
                i += 1;
                continue;
            }
            '/' if next == Some('/') => {
                while chars.get(i).is_some_and(|c| *c != '\n') {
                    i += 1;
                }
                continue;
            }
            '/' if next == Some('*') => {
                let start = line;
                i += 2;
                while !(chars.get(i) == Some(&'*') && chars.get(i + 1) == Some(&'/')) {
                    match chars.get(i) {
                        Some('\n') => line += 1,
                        Some(_) => {}
                        None => return refuse(start, "a comment doesn't end"),
                    }
                    i += 1;
                }
                i += 2;
                continue;
            }
            '#' if fresh => {
                let rest: String = chars[i..].iter().take_while(|c| **c != '\n').collect();
                let word = rest.split_whitespace().next().unwrap_or_default();
                if word != "#region" && word != "#endregion" {
                    return unsupported(line, word);
                }
                i += rest.chars().count();
                continue;
            }
            _ => {}
        }
        fresh = false;
        let start = line;
        let token = match c {
            '"' => {
                let (text, end) = quoted(&chars, i + 1, '"', line)?;
                i = end;
                Token::Text(text.into())
            }
            '@' if next == Some('"') => {
                let mut text = String::new();
                i += 2;
                loop {
                    match (chars.get(i), chars.get(i + 1)) {
                        (Some('"'), Some('"')) => {
                            text.push('"');
                            i += 2;
                        }
                        (Some('"'), _) => break,
                        (Some(c), _) => {
                            line += u32::from(*c == '\n');
                            text.push(*c);
                            i += 1;
                        }
                        (None, _) => return refuse(start, "a text doesn't end"),
                    }
                }
                i += 1;
                Token::Text(text.into())
            }
            '\'' => {
                let (text, end) = quoted(&chars, i + 1, '\'', line)?;
                i = end;
                let mut all = text.chars();
                match (all.next(), all.next()) {
                    (Some(c), None) if c.len_utf16() == 1 => Token::Char(c),
                    _ => return refuse(line, "a character is written wrong"),
                }
            }
            c if c.is_ascii_digit() => {
                let word: String = chars[i..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == '_').collect();
                i += word.len();
                if chars.get(i) == Some(&'.') && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()) {
                    return unsupported(line, &format!("{word}.{}", chars[i + 1]));
                }
                let value = match word.strip_prefix("0x").or_else(|| word.strip_prefix("0X")) {
                    Some(hex) => i32::from_str_radix(hex, 16).ok(),
                    None => word.parse().ok(),
                };
                match value {
                    Some(value) => Token::Int(value),
                    None => return unsupported(line, &word),
                }
            }
            c if c.is_alphabetic() || c == '_' => {
                let word: String = chars[i..].iter().take_while(|c| c.is_alphanumeric() || **c == '_').collect();
                i += word.chars().count();
                Token::Word(word.into())
            }
            _ => {
                let found = OPERATORS.iter().copied().find(|op| op.chars().enumerate().all(|(k, c)| chars.get(i + k) == Some(&c)));
                let Some(op) = found else { return unsupported(line, &c.to_string()) };
                i += op.len();
                Token::Op(op)
            }
        };
        out.push((token, start));
    }
    out.push((Token::End, line));
    Ok(out)
}

/// The text up to the closing `quote`, and where it goes on.
fn quoted(chars: &[char], mut i: usize, quote: char, line: u32) -> Parsed<(String, usize)> {
    let mut text = String::new();
    loop {
        match chars.get(i) {
            None | Some('\n') => return refuse(line, "a text doesn't end"),
            Some(c) if *c == quote => return Ok((text, i + 1)),
            Some('\\') => {
                let escape = chars.get(i + 1).copied().unwrap_or(' ');
                i += 2;
                text.push(match escape {
                    '\'' | '"' | '\\' => escape,
                    '0' => '\0',
                    'a' => '\x07',
                    'b' => '\x08',
                    'f' => '\x0c',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'v' => '\x0b',
                    'u' => {
                        let hex: String = chars.iter().skip(i).take(4).collect();
                        i += 4;
                        let code = Some(&hex).filter(|h| h.len() == 4).and_then(|h| u32::from_str_radix(h, 16).ok());
                        match code.and_then(char::from_u32) {
                            Some(c) => c,
                            None => return unsupported(line, &format!("\\u{hex}")),
                        }
                    }
                    other => return unsupported(line, &format!("\\{other}")),
                });
            }
            Some(c) => {
                text.push(*c);
                i += 1;
            }
        }
    }
}

/// `System.Windows.Forms.DialogResult` → `DialogResult`: the full names of
/// the types known here.
fn without_namespaces(tokens: Vec<(Token, u32)>) -> Vec<(Token, u32)> {
    const NAMESPACES: &[&str] = &["System", "System.IO", "System.Windows.Forms", "System.Windows", "System.Collections", "System.Collections.Generic"];
    let word = |i: usize| match tokens.get(i) {
        Some((Token::Word(w), _)) => Some(w.clone()),
        _ => None,
    };
    let dot = |i: usize| matches!(tokens.get(i), Some((Token::Op("."), _)));
    let mut out = Vec::with_capacity(tokens.len());
    let mut i = 0;
    while i < tokens.len() {
        if word(i).as_deref() == Some("System") && (i == 0 || !dot(i - 1)) {
            let (mut path, mut at) = ("System".to_string(), i);
            while dot(at + 1)
                && let Some(next) = word(at + 2)
            {
                at += 2;
                if is_type_name(&next) {
                    i = at;
                    break;
                }
                path = format!("{path}.{next}");
                if !NAMESPACES.contains(&path.as_str()) {
                    break;
                }
            }
        }
        out.push(tokens[i].clone());
        i += 1;
    }
    out
}

struct Parser {
    tokens: Vec<(Token, u32)>,
    at: usize,
    nesting: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.at].0
    }

    fn peek_after(&self, n: usize) -> &Token {
        self.tokens.get(self.at + n).map_or(&Token::End, |t| &t.0)
    }

    fn line(&self) -> u32 {
        self.tokens[self.at].1
    }

    /// The last token, [`Token::End`], stays.
    fn skip(&mut self) {
        self.at = (self.at + 1).min(self.tokens.len() - 1);
    }

    fn eat(&mut self, op: &str) -> bool {
        let found = matches!(self.peek(), Token::Op(o) if *o == op);
        if found {
            self.skip();
        }
        found
    }

    fn eat_word(&mut self, word: &str) -> bool {
        let found = matches!(self.peek(), Token::Word(w) if **w == *word);
        if found {
            self.skip();
        }
        found
    }

    fn expect(&mut self, op: &str) -> Parsed<()> {
        if self.eat(op) { Ok(()) } else { self.unexpected() }
    }

    fn expect_word(&mut self, word: &str) -> Parsed<()> {
        if self.eat_word(word) { Ok(()) } else { self.unexpected() }
    }

    fn unexpected<T>(&self) -> Parsed<T> {
        let line = self.line();
        match self.peek() {
            Token::Word(w) => unsupported(line, w),
            Token::Op(op) => unsupported(line, op),
            Token::Int(n) => unsupported(line, &n.to_string()),
            Token::Text(_) | Token::Char(_) => refuse(line, "a text is in an unexpected place"),
            Token::End => refuse(line, "the script ends too early"),
        }
    }

    /// A name the script gives to something.
    fn name(&mut self) -> Parsed<Name> {
        match self.peek().clone() {
            Token::Word(w) if !KEYWORDS.contains(&&*w) && !is_type_name(&w) => {
                self.skip();
                Ok(w)
            }
            _ => self.unexpected(),
        }
    }

    /// Run `read` one level deeper.
    fn nested<T>(&mut self, read: impl FnOnce(&mut Self) -> Parsed<T>) -> Parsed<T> {
        if self.nesting >= MAX_NESTING {
            return refuse(self.line(), "the script is nested too deep");
        }
        self.nesting += 1;
        let out = read(self);
        self.nesting -= 1;
        out
    }

    fn script(mut self) -> Parsed<Script> {
        while self.eat_word("using") {
            let line = self.line();
            let Token::Word(first) = self.peek().clone() else { return self.unexpected() };
            if !["System", "fomm", "Fomm", "Nexus", "FomodInstaller"].contains(&&*first) {
                return unsupported(line, &first);
            }
            self.skip();
            while self.eat(".") {
                let Token::Word(_) = self.peek() else { return self.unexpected() };
                self.skip();
            }
            self.expect(";")?;
        }
        while self.eat_word("public") || self.eat_word("internal") || self.eat_word("sealed") {}
        self.expect_word("class")?;
        self.expect_word("Script")?;
        self.expect(":")?;
        match self.peek().clone() {
            Token::Word(base) if base.ends_with("BaseScript") => self.skip(),
            _ => return self.unexpected(),
        }
        self.expect("{")?;
        let mut script = Script::default();
        while !self.eat("}") {
            self.member(&mut script)?;
        }
        while self.eat(";") {}
        match self.peek() {
            Token::End => Ok(script),
            _ => self.unexpected(),
        }
    }

    /// A field or method of the class.
    fn member(&mut self, script: &mut Script) -> Parsed<()> {
        let line = self.line();
        let (mut shared, mut constant) = (false, false);
        while let Token::Word(word) = self.peek().clone() {
            match &*word {
                "public" | "private" | "protected" | "internal" => {}
                "static" => shared = true,
                "const" => (shared, constant) = (true, true),
                "readonly" => constant = true,
                _ => break,
            }
            self.skip();
        }
        let kind = if self.eat_word("void") { None } else { Some(self.kind()?) };
        if !shared {
            return refuse(line, "something in the class isn't static");
        }
        let line = self.line();
        let name = self.name()?;
        if !constant && self.eat("(") {
            let mut params = Vec::new();
            while !self.eat(")") {
                if !params.is_empty() {
                    self.expect(",")?;
                }
                let kind = self.kind()?;
                params.push((kind, self.name()?));
            }
            self.expect("{")?;
            let body = self.block()?;
            script.functions.push(Function { line, result: kind, name, params, body });
            return Ok(());
        }
        let Some(kind) = kind else { return self.unexpected() };
        let mut name = name;
        loop {
            let value = if self.eat("=") { Some(self.initial(Some(&kind))?) } else { None };
            script.fields.push(Field { line, kind: kind.clone(), name, constant, value });
            if !self.eat(",") {
                return self.expect(";");
            }
            name = self.name()?;
        }
    }

    fn kind(&mut self) -> Parsed<Type> {
        match self.try_kind()? {
            Some(kind) => Ok(kind),
            None => self.unexpected(),
        }
    }

    /// A type, with `[]` after it; `None` (and nothing read) when there is none.
    fn try_kind(&mut self) -> Parsed<Option<Type>> {
        let Some(mut kind) = self.try_item_kind()? else { return Ok(None) };
        let mut levels = 0;
        while matches!((self.peek(), self.peek_after(1)), (Token::Op("["), Token::Op("]"))) {
            levels += 1;
            if levels > 3 {
                return self.unexpected();
            }
            self.skip();
            self.skip();
            kind = Type::Array(kind.into());
        }
        Ok(Some(kind))
    }

    fn try_item_kind(&mut self) -> Parsed<Option<Type>> {
        let Token::Word(word) = self.peek().clone() else { return Ok(None) };
        if &*word == "List" {
            self.skip();
            self.expect("<")?;
            let item = self.nested(Self::kind)?;
            self.expect(">")?;
            return Ok(Some(Type::List(item.into())));
        }
        let kind = simple_type(&word);
        if kind.is_some() {
            self.skip();
        }
        Ok(kind)
    }

    /// The rest of a block, after its `{`.
    fn block(&mut self) -> Parsed<Vec<Stmt>> {
        self.nested(|p| {
            let mut out = Vec::new();
            while !p.eat("}") {
                out.push(p.statement()?);
            }
            Ok(out)
        })
    }

    /// The statement under an `if` or a loop: not a declaration, as in C#.
    fn inner(&mut self) -> Parsed<Stmt> {
        let stmt = self.nested(Self::statement)?;
        match stmt.kind {
            StmtKind::Local { .. } => refuse(stmt.line, "a variable is declared where C# allows none"),
            _ => Ok(stmt),
        }
    }

    fn statement(&mut self) -> Parsed<Stmt> {
        let line = self.line();
        let kind = self.statement_kind()?;
        Ok(Stmt { line, kind })
    }

    fn statement_kind(&mut self) -> Parsed<StmtKind> {
        if self.eat("{") {
            return Ok(StmtKind::Block(self.block()?));
        }
        if self.eat(";") {
            return Ok(StmtKind::Block(Vec::new()));
        }
        if self.eat_word("if") {
            let mut branches = Vec::new();
            loop {
                let test = self.in_parens()?;
                branches.push((test, self.inner()?));
                if !self.eat_word("else") {
                    return Ok(StmtKind::If { branches, otherwise: None });
                }
                if !self.eat_word("if") {
                    let otherwise = Some(self.inner()?.into());
                    return Ok(StmtKind::If { branches, otherwise });
                }
            }
        }
        if self.eat_word("while") {
            let test = self.in_parens()?;
            return Ok(StmtKind::While { test, body: self.inner()?.into() });
        }
        if self.eat_word("do") {
            let body = self.inner()?.into();
            self.expect_word("while")?;
            let test = self.in_parens()?;
            self.expect(";")?;
            return Ok(StmtKind::DoWhile { body, test });
        }
        if self.eat_word("for") {
            return self.for_loop();
        }
        if self.eat_word("foreach") {
            self.expect("(")?;
            let kind = if self.eat_word("var") { None } else { Some(self.kind()?) };
            let name = self.name()?;
            self.expect_word("in")?;
            let of = self.expr()?;
            self.expect(")")?;
            return Ok(StmtKind::ForEach { kind, name, of, body: self.inner()?.into() });
        }
        if self.eat_word("switch") {
            let on = self.in_parens()?;
            self.expect("{")?;
            let mut sections = Vec::new();
            while !self.eat("}") {
                sections.push(self.nested(Self::section)?);
            }
            return Ok(StmtKind::Switch { on, sections });
        }
        let kind = if self.eat_word("break") {
            StmtKind::Break
        } else if self.eat_word("continue") {
            StmtKind::Continue
        } else if self.eat_word("return") {
            let value = if matches!(self.peek(), Token::Op(";")) { None } else { Some(self.expr()?) };
            StmtKind::Return(value)
        } else {
            let constant = self.eat_word("const");
            match self.declaration(constant)? {
                Some(local) => local,
                None if constant => return self.unexpected(),
                None => self.action()?,
            }
        };
        self.expect(";")?;
        Ok(kind)
    }

    fn in_parens(&mut self) -> Parsed<Expr> {
        self.expect("(")?;
        let value = self.expr()?;
        self.expect(")")?;
        Ok(value)
    }

    fn for_loop(&mut self) -> Parsed<StmtKind> {
        self.expect("(")?;
        let line = self.line();
        let mut first = Vec::new();
        if !self.eat(";") {
            match self.declaration(false)? {
                Some(kind) => first.push(Stmt { line, kind }),
                None => first = self.actions()?,
            }
            self.expect(";")?;
        }
        let test = if matches!(self.peek(), Token::Op(";")) { None } else { Some(self.expr()?) };
        self.expect(";")?;
        let each = if matches!(self.peek(), Token::Op(")")) { Vec::new() } else { self.actions()? };
        self.expect(")")?;
        Ok(StmtKind::For { first, test, each, body: self.inner()?.into() })
    }

    fn section(&mut self) -> Parsed<Section> {
        let mut labels = Vec::new();
        loop {
            if self.eat_word("case") {
                labels.push(Some(self.expr()?));
            } else if self.eat_word("default") {
                labels.push(None);
            } else if labels.is_empty() {
                return self.unexpected();
            } else {
                break;
            }
            self.expect(":")?;
        }
        let mut body = Vec::new();
        while !matches!(self.peek(), Token::Op("}")) && !matches!(self.peek(), Token::Word(w) if matches!(&**w, "case" | "default")) {
            body.push(self.statement()?);
        }
        Ok(Section { labels, body })
    }

    /// `int a = 1, b`; `None` (and nothing read) when it isn't one.
    fn declaration(&mut self, constant: bool) -> Parsed<Option<StmtKind>> {
        let start = self.at;
        let is_word = |t: &Token| matches!(t, Token::Word(_));
        let kind = if matches!(self.peek(), Token::Word(w) if &**w == "var") && is_word(self.peek_after(1)) {
            self.skip();
            None
        } else {
            match self.try_kind()? {
                Some(kind) if is_word(self.peek()) => Some(kind),
                _ => {
                    self.at = start;
                    return Ok(None);
                }
            }
        };
        let mut names = Vec::new();
        loop {
            let name = self.name()?;
            let value = if self.eat("=") { Some(self.initial(kind.as_ref())?) } else { None };
            let untyped = kind.is_none() && value.as_ref().is_none_or(|v| matches!(v.kind, ExprKind::Null));
            if untyped || (constant && value.is_none()) {
                return refuse(self.line(), format!("\"{name}\" needs a value"));
            }
            names.push((name, value));
            if !self.eat(",") {
                return Ok(Some(StmtKind::Local { kind, constant, names }));
            }
        }
    }

    /// A variable's first value; `{ … }` is an array's.
    fn initial(&mut self, kind: Option<&Type>) -> Parsed<Expr> {
        let line = self.line();
        if let Some(Type::Array(item)) = kind
            && matches!(self.peek(), Token::Op("{"))
        {
            let items = self.items()?;
            return node(line, ExprKind::Array { item: Some((**item).clone()), size: None, items: Some(items) });
        }
        self.expr()
    }

    fn actions(&mut self) -> Parsed<Vec<Stmt>> {
        let mut out = Vec::new();
        loop {
            let line = self.line();
            out.push(Stmt { line, kind: self.action()? });
            if !self.eat(",") {
                return Ok(out);
            }
        }
    }

    /// An assignment, a call or a step.
    fn action(&mut self) -> Parsed<StmtKind> {
        let target = self.expr()?;
        let assign = match self.peek() {
            Token::Op(op) => ASSIGN.iter().find(|(o, _)| o == op),
            _ => None,
        };
        if let Some((sign, op)) = assign {
            if !matches!(target.kind, ExprKind::Name(_) | ExprKind::Index(..)) {
                return unsupported(self.line(), sign);
            }
            self.skip();
            let value = self.expr()?;
            return Ok(StmtKind::Assign { target, op: *op, value });
        }
        // `Foo bar`: a type that isn't known.
        if let (ExprKind::Name(_), Token::Word(_)) = (&target.kind, self.peek()) {
            let ExprKind::Name(kind) = target.kind else { unreachable!() };
            return unsupported(target.line, &kind);
        }
        match target.kind {
            ExprKind::Call(..) | ExprKind::StaticCall(..) | ExprKind::MethodCall(..) | ExprKind::Step { .. } => Ok(StmtKind::Eval(target)),
            _ if matches!(self.peek(), Token::Op(";" | ")" | ",")) => refuse(target.line, "a statement does nothing"),
            _ => self.unexpected(),
        }
    }

    fn expr(&mut self) -> Parsed<Expr> {
        self.nested(|p| {
            let test = p.binary(1)?;
            let line = p.line();
            if !p.eat("?") {
                return Ok(test);
            }
            let yes = p.expr()?;
            p.expect(":")?;
            let no = p.expr()?;
            node(line, ExprKind::Choose(test.into(), yes.into(), no.into()))
        })
    }

    fn binary(&mut self, min: u8) -> Parsed<Expr> {
        let mut left = self.unary()?;
        loop {
            let found = match self.peek() {
                Token::Op(op) => BINARY.iter().find(|(o, level, _)| o == op && *level >= min),
                _ => None,
            };
            let Some(&(_, level, op)) = found else { return Ok(left) };
            let line = self.line();
            self.skip();
            let right = match op {
                Op::Coalesce => self.nested(|p| p.binary(level))?,
                _ => self.binary(level + 1)?,
            };
            left = node(line, ExprKind::Binary(op, left.into(), right.into()))?;
        }
    }

    fn unary(&mut self) -> Parsed<Expr> {
        let line = self.line();
        if self.eat("!") {
            let value = self.nested(Self::unary)?;
            return node(line, ExprKind::Not(value.into()));
        }
        if self.eat("-") {
            let value = self.nested(Self::unary)?;
            return node(line, ExprKind::Negate(value.into()));
        }
        for (sign, by) in [("++", 1), ("--", -1)] {
            if self.eat(sign) {
                let target = self.nested(Self::unary)?;
                return step(line, target, by, false);
            }
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Parsed<Expr> {
        let mut value = self.primary()?;
        loop {
            let line = self.line();
            value = if self.eat(".") {
                let Token::Word(name) = self.peek().clone() else { return self.unexpected() };
                self.skip();
                match self.eat("(") {
                    true => node(line, ExprKind::MethodCall(value.into(), name, self.args()?))?,
                    false => node(line, ExprKind::Member(value.into(), name))?,
                }
            } else if self.eat("[") {
                let index = self.expr()?;
                self.expect("]")?;
                node(line, ExprKind::Index(value.into(), index.into()))?
            } else if self.eat("++") {
                step(line, value, 1, true)?
            } else if self.eat("--") {
                step(line, value, -1, true)?
            } else {
                return Ok(value);
            };
        }
    }

    /// The rest of a call's arguments, after its `(`.
    fn args(&mut self) -> Parsed<Vec<Expr>> {
        let mut out = Vec::new();
        while !self.eat(")") {
            if !out.is_empty() {
                self.expect(",")?;
            }
            out.push(self.expr()?);
        }
        Ok(out)
    }

    /// `{ a, b, }`.
    fn items(&mut self) -> Parsed<Vec<Expr>> {
        self.expect("{")?;
        let mut out = Vec::new();
        while !self.eat("}") {
            out.push(self.expr()?);
            if !self.eat(",") {
                self.expect("}")?;
                break;
            }
        }
        Ok(out)
    }

    fn primary(&mut self) -> Parsed<Expr> {
        let line = self.line();
        let kind = match self.peek().clone() {
            Token::Int(n) => ExprKind::Int(n),
            Token::Char(c) => ExprKind::Char(c),
            Token::Text(t) => ExprKind::Text(t),
            Token::Op("(") => {
                self.skip();
                let start = self.at;
                // `(int)x`: a conversion.
                if self.try_kind()?.is_some() && matches!(self.peek(), Token::Op(")")) {
                    let words = self.tokens[start..self.at].iter().map(|(t, _)| match t {
                        Token::Word(w) => &**w,
                        Token::Op(op) => op,
                        _ => "",
                    });
                    return unsupported(line, &format!("({})", words.collect::<String>()));
                }
                self.at = start;
                let value = self.expr()?;
                self.expect(")")?;
                return Ok(value);
            }
            Token::Word(word) => match &*word {
                "true" => ExprKind::Bool(true),
                "false" => ExprKind::Bool(false),
                "null" => ExprKind::Null,
                "new" => {
                    self.skip();
                    return self.creation(line);
                }
                _ => {
                    if let Some(class) = class(&word) {
                        self.skip();
                        self.expect(".")?;
                        let Token::Word(member) = self.peek().clone() else { return self.unexpected() };
                        self.skip();
                        return match self.eat("(") {
                            true => node(line, ExprKind::StaticCall(class, member, self.args()?)),
                            false => node(line, ExprKind::Static(class, member)),
                        };
                    }
                    let name = self.name()?;
                    return match self.eat("(") {
                        true => node(line, ExprKind::Call(name, self.args()?)),
                        false => node(line, ExprKind::Name(name)),
                    };
                }
            },
            _ => return self.unexpected(),
        };
        self.skip();
        node(line, kind)
    }

    /// What follows `new`.
    fn creation(&mut self, line: u32) -> Parsed<Expr> {
        let brace = |p: &Self| matches!(p.peek(), Token::Op("{"));
        if self.eat("[") {
            self.expect("]")?;
            let items = self.items()?;
            return node(line, ExprKind::Array { item: None, size: None, items: Some(items) });
        }
        // `new T[]`: the brackets are read with the type.
        let kind = self.kind()?;
        if let Type::Array(item) = &kind {
            let items = self.items()?;
            return node(line, ExprKind::Array { item: Some((**item).clone()), size: None, items: Some(items) });
        }
        if self.eat("[") {
            let size = self.expr()?;
            self.expect("]")?;
            let items = if brace(self) { Some(self.items()?) } else { None };
            return node(line, ExprKind::Array { item: Some(kind), size: Some(size.into()), items });
        }
        if let Type::List(item) = &kind {
            let mut from = None;
            if !brace(self) {
                self.expect("(")?;
                let mut args = self.args()?;
                if args.len() > 1 {
                    return refuse(line, "a list is made of more than one thing");
                }
                from = args.pop().map(Box::new);
            }
            let items = if brace(self) { self.items()? } else { Vec::new() };
            return node(line, ExprKind::List { item: (**item).clone(), from, items });
        }
        if !matches!(kind, Type::Version | Type::SelectOption) {
            return unsupported(line, "new");
        }
        self.expect("(")?;
        let args = self.args()?;
        node(line, ExprKind::New(kind, args))
    }
}

fn step(line: u32, target: Expr, by: i32, after: bool) -> Parsed<Expr> {
    match target.kind {
        ExprKind::Name(_) | ExprKind::Index(..) => node(line, ExprKind::Step { target: target.into(), by, after }),
        _ => unsupported(line, if by > 0 { "++" } else { "--" }),
    }
}

fn node(line: u32, kind: ExprKind) -> Parsed<Expr> {
    let mut out = Expr { line, depth: 0, kind };
    out.depth = out.children().iter().map(|e| e.depth + 1).max().unwrap_or(0);
    if out.depth > MAX_DEPTH {
        return refuse(line, "an expression is too long");
    }
    Ok(out)
}
