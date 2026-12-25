use slug_vm::{DeferMode, SourceSpan, Value};

use super::SourcePosition;

#[derive(Debug)]
pub(super) struct Expr {
    pub(super) kind: ExprKind,
    pub(super) span: SourceSpan,
    /// Exclusive end of the expression's source.
    pub(super) end: SourcePosition,
    /// Levels from this expression down to its deepest leaf, counting
    /// pattern levels and every nested expression. The parser bounds it, so
    /// recursion over a tree, including dropping and cloning it, is bounded.
    pub(super) depth: u32,
}

// Cloning recurses through the whole tree, so it grows the stack like the
// compiler's passes do.
impl Clone for Expr {
    fn clone(&self) -> Self {
        super::stack::grow(|| Self {
            kind: self.kind.clone(),
            span: self.span.clone(),
            end: self.end,
            depth: self.depth,
        })
    }
}

impl Expr {
    /// The field names of a map literal whose keys are all string
    /// constants, as `{hp: 1, "name": n}`, which `value + {...}` sets as a
    /// struct's copy does. `None` for an empty literal, one with a computed
    /// key, or anything else.
    pub(crate) fn field_merge_names(&self) -> Option<Vec<String>> {
        let ExprKind::Map(entries) = &self.kind else {
            return None;
        };
        if entries.is_empty() {
            return None;
        }
        entries
            .iter()
            .map(|(key, _)| match &key.kind {
                ExprKind::Value(Value::Str(name)) => Some(name.to_string()),
                _ => None,
            })
            .collect()
    }

    pub(super) fn new(kind: ExprKind, span: SourceSpan, end: SourcePosition) -> Self {
        let mut expression = Self {
            kind,
            span,
            end,
            depth: 1,
        };
        let mut deepest = 0;
        expression.for_each_child(|child| deepest = deepest.max(child.depth));
        let mut tags = |tags: &[Tag]| {
            for tag in tags {
                for argument in &tag.arguments {
                    deepest = deepest.max(argument.depth);
                }
            }
        };
        match &expression.kind {
            ExprKind::Declare { pattern, .. } => deepest = deepest.max(pattern.depth()),
            ExprKind::Match { cases, .. } => {
                for case in cases {
                    for pattern in &case.patterns {
                        deepest = deepest.max(pattern.pattern.depth());
                    }
                }
            }
            ExprKind::Function { parameters, .. } => {
                for parameter in parameters {
                    tags(&parameter.tags);
                }
            }
            ExprKind::Foreign { signature, .. } => {
                for parameter in &signature.parameters {
                    tags(&parameter.tags);
                }
            }
            _ => {}
        }
        expression.depth = deepest.saturating_add(1);
        expression
    }

    /// The leftmost source position covered by this expression, including
    /// nested expressions that begin before its own focus span, such as the
    /// left operand of a binary operator.
    pub(super) fn extent_start(&self) -> SourcePosition {
        let mut start = SourcePosition {
            line: self.span.line,
            column: self.span.column,
        };
        self.for_each_child(|child| {
            let child = child.extent_start();
            if (child.line, child.column) < (start.line, start.column) {
                start = child;
            }
        });
        start
    }

    /// Calls `visit` with each expression directly nested in this one, in
    /// source order. It does not reach the expressions inside patterns.
    pub(super) fn for_each_child<'a>(&'a self, mut visit: impl FnMut(&'a Expr)) {
        let Ok(()) = self.try_for_each_child(|child| {
            visit(child);
            Ok::<(), std::convert::Infallible>(())
        });
    }

    /// [`Expr::for_each_child`], ending at the first error `visit` returns.
    ///
    /// A walk that treats only some kinds specially sends the rest here, so
    /// that this is what has to know where a new kind's children are.
    #[allow(clippy::too_many_lines)]
    pub(super) fn try_for_each_child<'a, E>(
        &'a self,
        mut visit: impl FnMut(&'a Expr) -> Result<(), E>,
    ) -> Result<(), E> {
        match &self.kind {
            ExprKind::Call { callee, arguments } => {
                visit(callee)?;
                for argument in arguments {
                    let value = match argument {
                        CallArgument::Positional(value)
                        | CallArgument::Named { value, .. }
                        | CallArgument::Spread(value) => value,
                    };
                    visit(value)?;
                }
            }
            ExprKind::Declare { value, tags, .. } => {
                for tag in tags {
                    for argument in &tag.arguments {
                        visit(argument)?;
                    }
                }
                visit(value)?;
            }
            ExprKind::Foreign {
                signature, tags, ..
            } => {
                for tag in tags {
                    for argument in &tag.arguments {
                        visit(argument)?;
                    }
                }
                for parameter in &signature.parameters {
                    if let Some(default) = &parameter.default {
                        visit(default)?;
                    }
                }
            }
            ExprKind::Function {
                parameters, body, ..
            } => {
                for parameter in parameters {
                    if let Some(default) = &parameter.default {
                        visit(default)?;
                    }
                }
                visit(body)?;
            }
            ExprKind::Assign { value, .. }
            | ExprKind::Return { value }
            | ExprKind::Throw { value }
            | ExprKind::Defer { value, .. }
            | ExprKind::Spawn { body: value, .. }
            | ExprKind::Prefix { value, .. }
            | ExprKind::TypeApply { callee: value, .. } => visit(value)?,
            ExprKind::Recur(arguments) => {
                for argument in arguments {
                    let value = match argument {
                        CallArgument::Positional(value)
                        | CallArgument::Named { value, .. }
                        | CallArgument::Spread(value) => value,
                    };
                    visit(value)?;
                }
            }
            ExprKind::Nursery { limit, body } => {
                if let Some(limit) = limit {
                    visit(limit)?;
                }
                visit(body)?;
            }
            ExprKind::Select(cases) => {
                for case in cases {
                    match &case.kind {
                        SelectCaseKind::Receive(value)
                        | SelectCaseKind::After(value)
                        | SelectCaseKind::Await(value) => visit(value)?,
                        SelectCaseKind::Send { channel, value } => {
                            visit(channel)?;
                            visit(value)?;
                        }
                        SelectCaseKind::Default => {}
                    }
                    if let Some(handler) = &case.handler {
                        visit(handler)?;
                    }
                }
            }
            ExprKind::Match { subject, cases } => {
                if let Some(subject) = subject {
                    visit(subject)?;
                }
                for case in cases {
                    if let Some(guard) = &case.guard {
                        visit(guard)?;
                    }
                    visit(&case.value)?;
                }
            }
            ExprKind::Binary { left, right, .. } => {
                visit(left)?;
                visit(right)?;
            }
            ExprKind::Block(values) => {
                for value in values {
                    visit(value)?;
                }
            }
            ExprKind::If {
                condition,
                then_branch,
                else_branch,
            } => {
                visit(condition)?;
                visit(then_branch)?;
                if let Some(else_branch) = else_branch {
                    visit(else_branch)?;
                }
            }
            ExprKind::List(values) => {
                for value in values {
                    let value = match value {
                        ListElement::Value(value) | ListElement::Spread(value) => value,
                    };
                    visit(value)?;
                }
            }
            ExprKind::Map(entries) => {
                for (key, value) in entries {
                    visit(key)?;
                    visit(value)?;
                }
            }
            ExprKind::StructInit { schema, fields } => {
                visit(schema)?;
                for (_, value) in fields {
                    visit(value)?;
                }
            }
            ExprKind::StructCopy { value, fields } => {
                visit(value)?;
                for (_, replacement) in fields {
                    visit(replacement)?;
                }
            }
            ExprKind::Index { collection, index } => {
                visit(collection)?;
                visit(index)?;
            }
            ExprKind::Slice {
                collection,
                start,
                end,
                step,
            } => {
                visit(collection)?;
                for bound in [start, end, step].into_iter().flatten() {
                    visit(bound)?;
                }
            }
            ExprKind::Enum { payloads, .. } => {
                for (_, fields) in payloads {
                    for field in fields {
                        if let Some(default) = &field.default {
                            visit(default)?;
                        }
                    }
                }
            }
            ExprKind::Resource { .. }
            | ExprKind::TypeAlias { .. }
            | ExprKind::Value(_)
            | ExprKind::Interpolate(_)
            | ExprKind::Documentation(_)
            | ExprKind::NotImplemented
            | ExprKind::Name(_) => {}
        }
        Ok(())
    }
}
#[derive(Clone, Debug)]
pub(super) enum ExprKind {
    Value(Value),
    Interpolate(Vec<StringPart>),
    Documentation(String),
    NotImplemented,
    Name(String),
    Declare {
        mutable: bool,
        /// A module-level `task var`, which every task owns a copy of.
        task: bool,
        exported: bool,
        pattern: Pattern,
        documentation: Option<String>,
        tags: Vec<Tag>,
        annotation: Option<TypeAnnotation>,
        value: Box<Expr>,
    },
    Foreign {
        exported: bool,
        name: String,
        documentation: Option<String>,
        tags: Vec<Tag>,
        signature: Box<ForeignSignature>,
    },
    Resource {
        exported: bool,
        name: String,
        documentation: Option<String>,
        tags: Vec<Tag>,
    },
    Enum {
        exported: bool,
        name: String,
        /// Every case's name, in declaration order.
        cases: Vec<String>,
        /// A generic enum's type parameters, which payload fields name.
        type_parameters: Vec<String>,
        /// Each payload-bearing case and its fields, in declaration order.
        payloads: Vec<(String, Vec<StructSchemaField>)>,
        documentation: Option<String>,
        tags: Vec<Tag>,
    },
    TypeAlias {
        exported: bool,
        name: String,
        /// The alias's type parameters, as in `type Pair<T, U> = [T, U]`.
        parameters: Vec<String>,
        annotation: TypeAnnotation,
    },
    Assign {
        name: String,
        value: Box<Expr>,
    },
    Return {
        value: Box<Expr>,
    },
    Throw {
        value: Box<Expr>,
    },
    Defer {
        value: Box<Expr>,
        mode: DeferMode,
        error_name: Option<String>,
    },
    Recur(Vec<CallArgument>),
    Nursery {
        limit: Option<Box<Expr>>,
        body: Box<Expr>,
    },
    /// `spawn` starts a task sharing live state; `fork` starts one that sees
    /// a snapshot (`fork: true`).
    Spawn {
        body: Box<Expr>,
        fork: bool,
    },
    Select(Vec<SelectCase>),
    Match {
        subject: Option<Box<Expr>>,
        cases: Vec<MatchCase>,
    },
    Binary {
        left: Box<Expr>,
        operator: Binary,
        right: Box<Expr>,
    },
    Prefix {
        operators: Vec<(Prefix, SourceSpan)>,
        value: Box<Expr>,
    },
    Call {
        callee: Box<Expr>,
        arguments: Vec<CallArgument>,
    },
    TypeApply {
        callee: Box<Expr>,
        arguments: Vec<TypeAnnotation>,
    },
    Function {
        type_parameters: Vec<String>,
        /// Each type parameter's bound, `T:{x: num}`, or none; empty when
        /// none has one.
        type_bounds: Vec<Option<TypeAnnotation>>,
        parameters: Vec<Parameter>,
        return_annotation: Option<TypeAnnotation>,
        body: Box<Expr>,
    },
    Block(Vec<Expr>),
    If {
        condition: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Option<Box<Expr>>,
    },
    List(Vec<ListElement>),
    Map(Vec<(Expr, Expr)>),
    StructInit {
        schema: Box<Expr>,
        fields: Vec<(String, Expr)>,
    },
    StructCopy {
        value: Box<Expr>,
        fields: Vec<(String, Expr)>,
    },
    Index {
        collection: Box<Expr>,
        index: Box<Expr>,
    },
    Slice {
        collection: Box<Expr>,
        start: Option<Box<Expr>>,
        end: Option<Box<Expr>>,
        step: Option<Box<Expr>>,
    },
}
#[derive(Clone, Debug)]
pub(super) struct SelectCase {
    pub(super) kind: SelectCaseKind,
    pub(super) handler: Option<Expr>,
}
#[derive(Clone, Debug)]
pub(super) enum SelectCaseKind {
    Receive(Expr),
    Send { channel: Expr, value: Box<Expr> },
    After(Expr),
    Await(Expr),
    Default,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum StringPart {
    Text(String),
    Name(String),
    /// `${expression}`: its tokens, which the parser reads as one
    /// expression, ending with `End`.
    Expr(Vec<Token>),
}
#[derive(Clone, Debug)]
pub(super) struct Parameter {
    pub(super) name: String,
    pub(super) discard: bool,
    pub(super) tags: Vec<Tag>,
    pub(super) annotation: Option<TypeAnnotation>,
    pub(super) default: Option<Expr>,
    pub(super) variadic: bool,
}
#[derive(Clone, Debug)]
pub(super) struct ForeignSignature {
    pub(super) type_parameters: Vec<String>,
    pub(super) parameters: Vec<Parameter>,
    pub(super) return_annotation: Option<TypeAnnotation>,
}
#[derive(Clone, Debug)]
pub(super) struct Tag {
    pub(super) name: String,
    pub(super) arguments: Vec<Expr>,
}
#[derive(Clone, Debug)]
pub(super) enum CallArgument {
    Positional(Expr),
    Named { name: String, value: Expr },
    Spread(Expr),
}
#[derive(Clone, Debug)]
pub(super) enum ListElement {
    Value(Expr),
    Spread(Expr),
}
#[derive(Clone, Debug)]
pub(super) struct StructSchemaField {
    pub(super) name: String,
    pub(super) annotation: Option<TypeAnnotation>,
    pub(super) default: Option<Expr>,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TypeAnnotation {
    Name(String),
    Apply {
        name: String,
        arguments: Vec<TypeAnnotation>,
    },
    Tuple(Vec<TypeAnnotation>),
    Union(Vec<TypeAnnotation>),
    /// A function type with type parameters of its own, `fn<T>(list<T>):T`:
    /// their names, each one's bound if it has one, `fn<T:{x: num}>(T):T`,
    /// its parameters, and its result.
    Poly {
        names: Vec<(String, Option<TypeAnnotation>)>,
        parameters: Vec<TypeAnnotation>,
        result: Box<TypeAnnotation>,
    },
    /// `{name: str, hp: num}`: fields in source order. `closed` is the
    /// `{| name: str, hp: num |}` form, which lists every key.
    Record {
        fields: Vec<(String, TypeAnnotation)>,
        closed: bool,
    },
    /// `"potion"`: the type of the one string `potion`.
    Literal(String),
    /// A whole number as a type: the type of that one number.
    Number(i64),
}

impl TypeAnnotation {
    /// The annotation as it is written, in source order: a function type as
    /// `fn(params):result`, which `Apply` holds as `fn` with its result
    /// first.
    pub(super) fn text(&self) -> String {
        match self {
            Self::Name(name) => name.clone(),
            Self::Literal(text) => format!("{text:?}"),
            Self::Number(value) => value.to_string(),
            Self::Apply { name, arguments } if name == "fn" && !arguments.is_empty() => {
                let parameters = arguments[1..]
                    .iter()
                    .map(Self::text)
                    .collect::<Vec<_>>()
                    .join(", ");
                format!("fn({parameters}):{}", arguments[0].text())
            }
            Self::Apply { name, arguments } => format!(
                "{name}<{}>",
                arguments
                    .iter()
                    .map(Self::text)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Poly {
                names,
                parameters,
                result,
            } => format!(
                "fn<{}>({}):{}",
                names
                    .iter()
                    .map(|(name, bound)| match bound {
                        Some(bound) => format!("{name}:{}", bound.text()),
                        None => name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
                parameters
                    .iter()
                    .map(Self::text)
                    .collect::<Vec<_>>()
                    .join(", "),
                result.text()
            ),
            Self::Tuple(elements) => format!(
                "[{}]",
                elements
                    .iter()
                    .map(Self::text)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Record { fields, closed } => {
                let fields = fields
                    .iter()
                    .map(|(name, annotation)| format!("{name}: {}", annotation.text()))
                    .collect::<Vec<_>>()
                    .join(", ");
                if *closed {
                    format!("{{| {fields} |}}")
                } else {
                    format!("{{{fields}}}")
                }
            }
            Self::Union(members) => {
                let last = members.len().saturating_sub(1);
                members
                    .iter()
                    .enumerate()
                    .map(|(index, member)| {
                        // A function type's result takes the rest of a
                        // union, so one that is not last is grouped.
                        if index < last && member.is_function_type() {
                            format!("({})", member.text())
                        } else {
                            member.text()
                        }
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            }
        }
    }

    fn is_function_type(&self) -> bool {
        matches!(self, Self::Poly { .. })
            || matches!(self, Self::Apply { name, arguments } if name == "fn" && !arguments.is_empty())
    }
}
#[derive(Clone, Debug)]
pub(super) struct MatchCase {
    pub(super) patterns: Vec<CasePattern>,
    pub(super) guard: Option<Expr>,
    pub(super) value: Expr,
    pub(super) span: SourceSpan,
    /// Where the case's first pattern begins.
    pub(super) start: SourcePosition,
    /// Exclusive end of the case body.
    pub(super) end: SourcePosition,
}
#[derive(Clone, Debug)]
pub(super) struct CasePattern {
    pub(super) pattern: Pattern,
    pub(super) constraint: Option<TypeAnnotation>,
}
#[derive(Clone, Debug)]
pub(super) enum RestPattern {
    Discard,
    Binding(String),
}
#[derive(Clone, Debug)]
pub(super) enum MapPatternKey {
    String(String),
    Computed(Expr),
}
#[derive(Clone, Debug)]
pub(super) enum Pattern {
    Literal(Value),
    Wildcard,
    Binding(String),
    Pinned(String),
    At {
        name: String,
        pattern: Box<Pattern>,
    },
    /// A binding or wildcard with a type, inside a list or map pattern, as
    /// the `c: str` of `[true, c: str]`: it matches a value of that type,
    /// bound as that type. `span` is the colon's, where the checker records
    /// the type it resolves to.
    Typed {
        pattern: Box<Pattern>,
        annotation: Box<TypeAnnotation>,
        span: Box<SourceSpan>,
    },
    List {
        items: Vec<Pattern>,
        rest: Option<RestPattern>,
    },
    Map {
        entries: Vec<(MapPatternKey, Pattern)>,
        rest: Option<RestPattern>,
        exact: bool,
    },
    /// Binds every string key of a map into a top-level declaration scope.
    MapAll,
    EnumCase {
        path: String,
        case: String,
    },
}
impl Pattern {
    /// Levels from this pattern down to its deepest leaf, including the
    /// depth of any computed map key.
    pub(super) fn depth(&self) -> u32 {
        let nested = match self {
            Pattern::At { pattern, .. } | Pattern::Typed { pattern, .. } => pattern.depth(),
            Pattern::List { items, .. } => items.iter().map(Pattern::depth).max().unwrap_or(0),
            Pattern::Map { entries, .. } => entries
                .iter()
                .map(|(key, pattern)| {
                    let key = match key {
                        MapPatternKey::Computed(key) => key.depth,
                        MapPatternKey::String(_) => 0,
                    };
                    key.max(pattern.depth())
                })
                .max()
                .unwrap_or(0),
            Pattern::Literal(_)
            | Pattern::Wildcard
            | Pattern::Binding(_)
            | Pattern::Pinned(_)
            | Pattern::MapAll
            | Pattern::EnumCase { .. } => 0,
        };
        nested.saturating_add(1)
    }
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Binary {
    Or,
    And,
    /// `??`: the left operand unless it is `nil`, else the right one.
    Coalesce,
    BitOr,
    BitXor,
    BitAnd,
    ShiftLeft,
    ShiftRight,
    Pipeline,
    Append,
    Prepend,
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
    Equal,
    NotEqual,
    Greater,
    GreaterEqual,
    Less,
    LessEqual,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Prefix {
    Negate,
    Not,
    BitNot,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Token {
    pub(super) kind: TokenKind,
    pub(super) span: SourceSpan,
    /// Exclusive end of the token's source.
    pub(super) end: SourcePosition,
}
#[derive(Clone, Debug, PartialEq)]
pub(super) enum TokenKind {
    Int(i64),
    Float(f64),
    Bytes(Vec<u8>),
    Interpolated(Vec<StringPart>),
    Documentation(String),
    NotImplemented,
    Name(String),
    Export,
    Foreign,
    Resource,
    Enum,
    Val,
    Var,
    Fn,
    If,
    Else,
    Return,
    Throw,
    Defer,
    Onsuccess,
    Onerror,
    Recur,
    Nursery,
    Spawn,
    Fork,
    Select,
    /// `as`, the checked conversion `value as Type`.
    As,
    Match,
    Struct,
    Copy,
    True,
    False,
    Nil,
    Plus,
    ColonPlus,
    PlusColon,
    Minus,
    Star,
    Slash,
    Pipeline,
    Percent,
    Eq,
    EqEq,
    Bang,
    BangEq,
    Less,
    LessEq,
    Greater,
    GreaterEq,
    AndAnd,
    OrOr,
    QuestionQuestion,
    Ampersand,
    Pipe,
    ShiftLeft,
    ShiftRight,
    Tilde,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LExactMap,
    RExactMap,
    LBracket,
    RBracket,
    Comma,
    Colon,
    At,
    Caret,
    Dot,
    Ellipsis,
    Arrow,
    /// A statement separator from a newline.
    Sep,
    /// A statement separator written as `;`. Enum and struct member lists
    /// accept newlines but not semicolons.
    Semicolon,
    BlankSep,
    End,
}

impl Pattern {
    /// Whether testing this pattern evaluates nothing: no pinned binding
    /// loads and no computed map keys.
    pub(super) fn is_static(&self) -> bool {
        match self {
            Self::Literal(_)
            | Self::Wildcard
            | Self::Binding(_)
            | Self::MapAll
            | Self::EnumCase { .. } => true,
            // A typed binding's check may need the operands a match takes.
            Self::Pinned(_) | Self::Typed { .. } => false,
            Self::At { pattern, .. } => pattern.is_static(),
            Self::List { items, .. } => items.iter().all(Self::is_static),
            Self::Map { entries, .. } => entries
                .iter()
                .all(|(key, value)| matches!(key, MapPatternKey::String(_)) && value.is_static()),
        }
    }
}

impl TokenKind {
    /// The source text of a closing delimiter, which is the only token a fix
    /// may insert.
    pub(super) const fn closing_text(&self) -> Option<&'static str> {
        match self {
            Self::RParen => Some(")"),
            Self::RBracket => Some("]"),
            Self::RBrace => Some("}"),
            Self::RExactMap => Some("|}"),
            _ => None,
        }
    }

    /// The word, when this token is a reserved word, which cannot be a name.
    pub(super) fn reserved_word(&self) -> Option<&'static str> {
        Some(match self {
            Self::Export => "export",
            Self::Foreign => "foreign",
            Self::Resource => "resource",
            Self::Enum => "enum",
            Self::Val => "val",
            Self::Var => "var",
            Self::Fn => "fn",
            Self::If => "if",
            Self::Else => "else",
            Self::Return => "return",
            Self::Throw => "throw",
            Self::Defer => "defer",
            Self::Onsuccess => "onsuccess",
            Self::Onerror => "onerror",
            Self::Recur => "recur",
            Self::Nursery => "nursery",
            Self::Spawn => "spawn",
            Self::Fork => "fork",
            Self::Select => "select",
            Self::As => "as",
            Self::Match => "match",
            Self::Struct => "struct",
            Self::Copy => "copy",
            Self::True => "true",
            Self::False => "false",
            Self::Nil => "nil",
            _ => return None,
        })
    }

    /// A short description of this token for diagnostics, such as `` `}` ``
    /// or ``name `x` ``.
    pub(super) fn describe(&self) -> String {
        match self {
            Self::Int(_) | Self::Float(_) => "number".into(),
            Self::Bytes(_) => "byte literal".into(),
            Self::Interpolated(_) => "string".into(),
            Self::Documentation(_) => "documentation block".into(),
            Self::Name(name) => format!("name `{name}`"),
            Self::Export => "`export`".into(),
            Self::Foreign => "`foreign`".into(),
            Self::Resource => "`resource`".into(),
            Self::Enum => "`enum`".into(),
            Self::Val => "`val`".into(),
            Self::Var => "`var`".into(),
            Self::Fn => "`fn`".into(),
            Self::If => "`if`".into(),
            Self::Else => "`else`".into(),
            Self::Return => "`return`".into(),
            Self::Throw => "`throw`".into(),
            Self::Defer => "`defer`".into(),
            Self::Onsuccess => "`onsuccess`".into(),
            Self::Onerror => "`onerror`".into(),
            Self::Recur => "`recur`".into(),
            Self::Nursery => "`nursery`".into(),
            Self::Spawn => "`spawn`".into(),
            Self::Fork => "`fork`".into(),
            Self::Select => "`select`".into(),
            Self::As => "`as`".into(),
            Self::Match => "`match`".into(),
            Self::Struct => "`struct`".into(),
            Self::Copy => "`copy`".into(),
            Self::True => "`true`".into(),
            Self::False => "`false`".into(),
            Self::Nil => "`nil`".into(),
            Self::Plus => "`+`".into(),
            Self::ColonPlus => "`:+`".into(),
            Self::PlusColon => "`+:`".into(),
            Self::Minus => "`-`".into(),
            Self::Star => "`*`".into(),
            Self::Slash => "`/`".into(),
            Self::Pipeline => "`/>`".into(),
            Self::Percent => "`%`".into(),
            Self::Eq => "`=`".into(),
            Self::EqEq => "`==`".into(),
            Self::Bang => "`!`".into(),
            Self::BangEq => "`!=`".into(),
            Self::Less => "`<`".into(),
            Self::LessEq => "`<=`".into(),
            Self::Greater => "`>`".into(),
            Self::GreaterEq => "`>=`".into(),
            Self::AndAnd => "`&&`".into(),
            Self::OrOr => "`||`".into(),
            Self::QuestionQuestion => "`??`".into(),
            Self::Ampersand => "`&`".into(),
            Self::Pipe => "`|`".into(),
            Self::ShiftLeft => "`<<`".into(),
            Self::ShiftRight => "`>>`".into(),
            Self::Tilde => "`~`".into(),
            Self::LParen => "`(`".into(),
            Self::RParen => "`)`".into(),
            Self::LBrace => "`{`".into(),
            Self::RBrace => "`}`".into(),
            Self::LExactMap => "`{|`".into(),
            Self::RExactMap => "`|}`".into(),
            Self::LBracket => "`[`".into(),
            Self::RBracket => "`]`".into(),
            Self::Comma => "`,`".into(),
            Self::Colon => "`:`".into(),
            Self::At => "`@`".into(),
            Self::Caret => "`^`".into(),
            Self::Dot => "`.`".into(),
            Self::Ellipsis => "`...`".into(),
            Self::Arrow => "`=>`".into(),
            Self::NotImplemented => "`???`".into(),
            Self::Sep => "statement separator".into(),
            Self::Semicolon => "`;`".into(),
            Self::BlankSep => "blank line".into(),
            Self::End => "end of input".into(),
        }
    }
}
