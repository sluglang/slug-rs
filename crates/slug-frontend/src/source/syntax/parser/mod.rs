//! The recursive-descent parser: token handling, expressions by precedence,
//! functions, blocks, conditionals, and concurrency forms. Its children
//! parse the larger sub-grammars:
//!
//! - `declarations`: statements, declarations, documentation, and tags.
//! - `collections`: lists, maps, and structs.
//! - `patterns`: `match` and its patterns.
//! - `types`: type annotations.

use slug_vm::{PackLayout, SourceSpan, Value};

use super::ast::{
    Binary, BytesPart, CallArgument, Expr, ExprKind, ListElement, Parameter, Pattern, Prefix,
    SelectCase, SelectCaseKind, StringPart, Token, TokenKind,
};
use super::{SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange};

mod collections;
mod declarations;
mod patterns;
mod types;

const STRUCT_FIELD_SEPARATOR: &str = "expected comma or newline between struct fields";

const MAX_PARSE_NESTING: usize = 256;

/// The deepest expression tree the parser builds: an `else if` chain or an
/// operator chain adds a level per link without nesting. Compiler passes
/// grow their stack as they recurse (see `stack`), but dropping a tree does
/// not, and a 2 MiB debug-build thread drops trees over 10,000 levels deep.
const MAX_EXPRESSION_DEPTH: u32 = 4096;

/// Stateful parser for the source front end.
pub(super) struct Parser {
    tokens: Vec<Token>,
    index: usize,
    nesting: usize,
    /// Recursive descents in progress: into an expression, or along an
    /// `else if`, `??`, or `+:` chain. `nesting` counts only bracketed
    /// constructs; this bounds the parser's own recursion.
    chain: u32,
    match_subject_nesting: Option<usize>,
    pipeline_enabled: bool,
    /// How many hidden bindings `${...}` interpolations have introduced, so
    /// each gets a name of its own, the same on every parse.
    interpolations: usize,
    /// Each `|` written between a match case's patterns, as other languages
    /// write alternatives, read as the `,` Slug uses so that the parse goes
    /// on and one error can fix them all.
    pipe_alternatives: Vec<Token>,
}

impl Parser {
    pub(super) fn new(tokens: Vec<Token>) -> Self {
        Self {
            tokens,
            index: 0,
            nesting: 0,
            chain: 0,
            match_subject_nesting: None,
            pipeline_enabled: true,
            interpolations: 0,
            pipe_alternatives: Vec::new(),
        }
    }

    /// A string literal's expression: a plain string; an interpolation of
    /// names; or, with `${expression}` parts, a block that binds each such
    /// expression, in order, to a name no source can write and interpolates
    /// those names, so every later pass sees only constructs it knows.
    fn interpolated(
        &mut self,
        parts: Vec<StringPart>,
        span: &SourceSpan,
        end: SourcePosition,
    ) -> Result<ExprKind, SourceError> {
        if let [StringPart::Text(value)] = parts.as_slice() {
            return Ok(ExprKind::Value(Value::string(value.clone())));
        }
        if !parts.iter().any(|part| matches!(part, StringPart::Expr(_))) {
            return Ok(ExprKind::Interpolate(parts));
        }
        let mut block = Vec::new();
        let mut named = Vec::with_capacity(parts.len());
        for part in parts {
            let StringPart::Expr(tokens) = part else {
                named.push(part);
                continue;
            };
            let name = self.bind(tokens, &mut block)?;
            named.push(StringPart::Name(name));
        }
        block.push(Expr::new(ExprKind::Interpolate(named), span.clone(), end));
        Ok(ExprKind::Block(block))
    }

    /// Reads the expression of `tokens`, a `${...}`, and declares its value
    /// in `block` under a name no source can write.
    fn bind(&mut self, tokens: Vec<Token>, block: &mut Vec<Expr>) -> Result<String, SourceError> {
        let mut parser = Self::new(tokens);
        parser.interpolations = self.interpolations;
        // The expression is part of this one, so the limits run on into
        // it rather than starting again.
        parser.nesting = self.nesting;
        parser.chain = self.chain;
        parser.separators();
        let value = parser.expression()?;
        parser.separators();
        if !parser.matches(&TokenKind::End) {
            return Err(SourceError::at_token(
                SourceErrorCode::ExpectedSyntax,
                "expected `}` after the interpolated expression",
                parser.peek(),
            ));
        }
        self.interpolations = parser.interpolations;
        let name = format!("#{}", self.interpolations);
        self.interpolations += 1;
        let (value_span, value_end) = (value.span.clone(), value.end);
        block.push(Expr::new(
            ExprKind::Declare {
                mutable: false,
                task: false,
                exported: false,
                pattern: Pattern::Binding(name.clone()),
                documentation: None,
                tags: Vec::new(),
                annotation: None,
                value: Box::new(value),
            },
            value_span,
            value_end,
        ));
        Ok(name)
    }

    /// A bytes template, its field values bound as an interpolation's are.
    fn bytes_template(
        &mut self,
        parts: Vec<BytesPart>,
        span: &SourceSpan,
        end: SourcePosition,
    ) -> Result<ExprKind, SourceError> {
        let mut layout = PackLayout::default();
        let mut block = Vec::new();
        let mut values = Vec::new();
        for part in parts {
            let tokens = match part {
                BytesPart::Literal(bytes) => {
                    layout.literal(&bytes);
                    continue;
                }
                BytesPart::Field(tokens) => tokens,
            };
            let tokens = typed_field(&mut layout, tokens, span)?;
            values.push(self.bind(tokens, &mut block)?);
        }
        block.push(Expr::new(
            ExprKind::Pack {
                layout: layout.into_bytes(),
                values,
            },
            span.clone(),
            end,
        ));
        Ok(ExprKind::Block(block))
    }

    fn peek(&self) -> &Token {
        &self.tokens[self.index]
    }
    fn kind(&self) -> &TokenKind {
        &self.peek().kind
    }
    /// The exclusive end of the last consumed token, which ends any
    /// expression completed by that token.
    /// Where the next token begins.
    fn position(&self) -> SourcePosition {
        let span = &self.peek().span;
        SourcePosition {
            line: span.line,
            column: span.column,
        }
    }
    fn previous_end(&self) -> SourcePosition {
        self.tokens[self.index.saturating_sub(1)].end
    }
    fn next(&mut self) -> Token {
        let token = self.peek().clone();
        self.index += 1;
        token
    }
    fn matches(&self, kind: &TokenKind) -> bool {
        std::mem::discriminant(self.kind()) == std::mem::discriminant(kind)
    }
    fn consume(&mut self, kind: &TokenKind, message: &str) -> Result<Token, SourceError> {
        if self.matches(kind) {
            Ok(self.next())
        } else {
            Err(self.expected_token(kind, message))
        }
    }
    /// An error requiring `kind` at the next token. At the end of input the
    /// parser has already read everything as inside the open construct, so
    /// inserting its closing delimiter after the last token completes the
    /// program as parsed; that is the one fix offered.
    fn expected_token(&self, kind: &TokenKind, message: &str) -> SourceError {
        let mut error =
            SourceError::at_token(SourceErrorCode::ExpectedSyntax, message, self.peek());
        error.expected = Some(kind.describe().into());
        if let (TokenKind::End, Some(text)) = (self.kind(), kind.closing_text()) {
            let at = self.previous_end();
            error = error.with_fix(
                format!("insert `{text}`"),
                SourceEdit {
                    range: SourceRange { start: at, end: at },
                    text: text.into(),
                },
            );
        }
        error
    }
    /// The text of a token that names a map key, property, or struct field:
    /// an identifier or, since a key is never a binding, a reserved word.
    /// A literal map key at `index`, with the tokens it spans: a number,
    /// possibly negated, bytes, `true`, or `false`. Other reserved words are
    /// string keys, as names are.
    fn literal_key_at(&self, index: usize) -> Option<(Value, usize)> {
        let kind = |offset: usize| self.tokens.get(index + offset).map(|token| &token.kind);
        match kind(0)? {
            TokenKind::Int(value) => Some((Value::Int(*value), 1)),
            TokenKind::Float(value) => Some((Value::Float(*value), 1)),
            TokenKind::Bytes(value) => Some((Value::Bytes(value.clone().into()), 1)),
            TokenKind::True => Some((Value::Bool(true), 1)),
            TokenKind::False => Some((Value::Bool(false), 1)),
            TokenKind::Minus => match kind(1)? {
                TokenKind::Int(value) => Some((Value::Int(value.checked_neg()?), 2)),
                TokenKind::Float(value) => Some((Value::Float(-value), 2)),
                _ => None,
            },
            _ => None,
        }
    }
    /// Takes a literal map key at the current token, if there is one.
    fn literal_key(&mut self) -> Option<Expr> {
        super::stack::grow(|| {
            let (value, count) = self.literal_key_at(self.index)?;
            let span = self.peek().span.clone();
            for _ in 0..count {
                self.next();
            }
            Some(Expr::new(ExprKind::Value(value), span, self.previous_end()))
        })
    }
    fn key_name(kind: &TokenKind) -> Option<String> {
        match kind {
            TokenKind::Name(name) => Some(name.clone()),
            other => other.reserved_word().map(str::to_owned),
        }
    }
    /// An error for `token` where a name was expected, saying so when it is
    /// a reserved word, the likely mistake.
    fn expected_name(token: &Token, message: &str) -> SourceError {
        let mut error = match token.kind.reserved_word() {
            Some(word) => SourceError::at(
                SourceErrorCode::ExpectedSyntax,
                format!("`{word}` is a reserved word and cannot be used as a name"),
                token.span.clone(),
            ),
            None => SourceError::at(SourceErrorCode::ExpectedSyntax, message, token.span.clone()),
        }
        .with_end(token.end);
        error.actual = Some(token.kind.describe().into());
        error
    }
    fn separators(&mut self) {
        while self.is_separator() {
            self.next();
        }
    }
    fn is_separator(&self) -> bool {
        matches!(
            self.kind(),
            TokenKind::Sep | TokenKind::BlankSep | TokenKind::Semicolon
        )
    }
    fn enter_nesting(&mut self, span: SourceSpan) -> Result<(), SourceError> {
        if self.nesting == MAX_PARSE_NESTING {
            return Err(SourceError::at(
                SourceErrorCode::NestingLimitExceeded,
                "source nesting limit exceeded",
                span,
            ));
        }
        self.nesting += 1;
        Ok(())
    }
    fn leave_nesting(&mut self) {
        self.nesting -= 1;
    }
    /// Parses one more recursive descent, failing before the recursion
    /// exceeds [`MAX_EXPRESSION_DEPTH`].
    fn chained<T>(
        &mut self,
        span: &SourceSpan,
        parse: impl FnOnce(&mut Self) -> Result<T, SourceError>,
    ) -> Result<T, SourceError> {
        if self.chain >= MAX_EXPRESSION_DEPTH {
            return Err(SourceError::at(
                SourceErrorCode::NestingLimitExceeded,
                "source nesting limit exceeded",
                span.clone(),
            ));
        }
        self.chain += 1;
        let result = parse(self);
        self.chain -= 1;
        result
    }
    /// `expression`, unless it is deeper than [`MAX_EXPRESSION_DEPTH`].
    fn bounded(expression: Expr) -> Result<Expr, SourceError> {
        if expression.depth > MAX_EXPRESSION_DEPTH {
            return Err(SourceError::at(
                SourceErrorCode::NestingLimitExceeded,
                "source nesting limit exceeded",
                expression.span.clone(),
            ));
        }
        Ok(expression)
    }

    pub(super) fn parse(&mut self) -> Result<Vec<Expr>, SourceError> {
        let parsed = self.statements();
        // The first `|` alternative comes before any error the parse met
        // after it, which the `,` it was read as may have caused.
        if self.pipe_alternatives.is_empty() {
            parsed
        } else {
            Err(self.pattern_alternative_pipes(None))
        }
    }

    fn statements(&mut self) -> Result<Vec<Expr>, SourceError> {
        let mut expressions = Vec::new();
        self.separators();
        while !self.matches(&TokenKind::End) {
            expressions.push(self.statement()?);
            if !matches!(
                self.kind(),
                TokenKind::End
                    | TokenKind::Sep
                    | TokenKind::BlankSep
                    | TokenKind::Semicolon
                    | TokenKind::Documentation(_)
            ) {
                return Err(SourceError::at_token(
                    SourceErrorCode::ExpectedSyntax,
                    "expected statement separator",
                    self.peek(),
                ));
            }
            self.separators();
        }
        Ok(expressions)
    }

    fn expression(&mut self) -> Result<Expr, SourceError> {
        let span = self.peek().span.clone();
        let expression = self.chained(&span, Self::expression_body)?;
        Self::bounded(expression)
    }
    fn expression_body(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            if let (
                TokenKind::Name(name),
                Some(Token {
                    kind: TokenKind::Eq,
                    ..
                }),
            ) = (self.kind().clone(), self.tokens.get(self.index + 1))
            {
                let span = self.next().span;
                self.next();
                self.enter_nesting(span.clone())?;
                let value = self.expression()?;
                self.leave_nesting();
                return Ok(Expr::new(
                    ExprKind::Assign {
                        name,
                        value: Box::new(value),
                    },
                    span,
                    self.previous_end(),
                ));
            }
            self.binary(0)
        })
    }

    fn select_header_expression(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let pipeline_enabled = self.pipeline_enabled;
            self.pipeline_enabled = false;
            let expression = self.expression();
            self.pipeline_enabled = pipeline_enabled;
            expression
        })
    }

    fn binary(&mut self, minimum: u8) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let mut left = self.converted()?;
            loop {
                let (operator, precedence) = match self.kind() {
                    TokenKind::OrOr => (Binary::Or, 1),
                    TokenKind::AndAnd => (Binary::And, 2),
                    TokenKind::EqEq => (Binary::Equal, 3),
                    TokenKind::BangEq => (Binary::NotEqual, 3),
                    TokenKind::Less => (Binary::Less, 4),
                    TokenKind::LessEq => (Binary::LessEqual, 4),
                    TokenKind::Greater => (Binary::Greater, 4),
                    TokenKind::GreaterEq => (Binary::GreaterEqual, 4),
                    TokenKind::QuestionQuestion => (Binary::Coalesce, 5),
                    TokenKind::Pipe => (Binary::BitOr, 6),
                    TokenKind::Caret => (Binary::BitXor, 7),
                    TokenKind::Ampersand => (Binary::BitAnd, 8),
                    TokenKind::ShiftLeft => (Binary::ShiftLeft, 9),
                    TokenKind::ShiftRight => (Binary::ShiftRight, 9),
                    TokenKind::Plus => (Binary::Add, 10),
                    TokenKind::Minus => (Binary::Subtract, 10),
                    TokenKind::Star => (Binary::Multiply, 11),
                    TokenKind::Slash => (Binary::Divide, 11),
                    TokenKind::Percent => (Binary::Modulo, 11),
                    TokenKind::ColonPlus => (Binary::Append, 12),
                    TokenKind::PlusColon => (Binary::Prepend, 12),
                    _ => break,
                };
                if precedence < minimum {
                    break;
                }
                let span = self.next().span;
                // `+:` and `??` group to the right, recursing once per link.
                let right = if matches!(operator, Binary::Coalesce)
                    && matches!(self.kind(), TokenKind::Return | TokenKind::Throw)
                {
                    self.leaving()?
                } else if matches!(operator, Binary::Prepend | Binary::Coalesce) {
                    self.chained(&span, |parser| parser.binary(precedence))?
                } else {
                    self.binary(precedence + 1)?
                };
                left = Self::bounded(Expr::new(
                    ExprKind::Binary {
                        left: Box::new(left),
                        operator,
                        right: Box::new(right),
                    },
                    span,
                    self.previous_end(),
                ))?;
            }
            Ok(left)
        })
    }
    /// The `return` or `throw` after `??`, as the block of it alone.
    fn leaving(&mut self) -> Result<Expr, SourceError> {
        let span = self.peek().span.clone();
        let statement = self.statement()?;
        Ok(Expr::new(
            ExprKind::Block(vec![statement]),
            span,
            self.previous_end(),
        ))
    }

    /// An operand with any conversions, `value as Type`, applied: they bind
    /// tighter than every binary operator and looser than prefix ones. A
    /// conversion is a call of the builtin `as` with its type as the type
    /// argument, `as<Type>(value)`, whose result the checker checks.
    fn converted(&mut self) -> Result<Expr, SourceError> {
        let mut value = self.prefix()?;
        while self.matches(&TokenKind::As) {
            let span = self.next().span;
            let annotation = self.type_annotation()?;
            let end = self.previous_end();
            let callee = Expr::new(
                ExprKind::TypeApply {
                    callee: Box::new(Expr::new(ExprKind::Name("as".into()), span.clone(), end)),
                    arguments: vec![annotation],
                },
                span.clone(),
                end,
            );
            value = Expr::new(
                ExprKind::Call {
                    callee: Box::new(callee),
                    arguments: vec![CallArgument::Positional(value)],
                },
                span,
                end,
            );
        }
        Ok(value)
    }
    fn prefix(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let mut operators = Vec::new();
            while self.matches(&TokenKind::Minus)
                || self.matches(&TokenKind::Bang)
                || self.matches(&TokenKind::Tilde)
            {
                let token = self.next();
                let operator = match token.kind {
                    TokenKind::Minus => Prefix::Negate,
                    TokenKind::Bang => Prefix::Not,
                    TokenKind::Tilde => Prefix::BitNot,
                    _ => unreachable!("prefix token was checked"),
                };
                operators.push((operator, token.span));
            }
            let mut value = self.postfix()?;
            while self.pipeline_enabled && self.matches(&TokenKind::Pipeline) {
                let span = self.next().span;
                let right = self.postfix()?;
                value = Self::bounded(Expr::new(
                    ExprKind::Binary {
                        left: Box::new(value),
                        operator: Binary::Pipeline,
                        right: Box::new(right),
                    },
                    span,
                    self.previous_end(),
                ))?;
            }
            if operators.is_empty() {
                Ok(value)
            } else {
                let span = operators[0].1.clone();
                Ok(Expr::new(
                    ExprKind::Prefix {
                        operators,
                        value: Box::new(value),
                    },
                    span,
                    self.previous_end(),
                ))
            }
        })
    }

    fn postfix(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let mut value = self.primary()?;
            loop {
                value = Self::bounded(value)?;
                if self.matches(&TokenKind::LParen) {
                    let delimiter = self.next();
                    self.enter_nesting(delimiter.span)?;
                    let arguments = self.call_arguments()?;
                    self.consume(&TokenKind::RParen, "expected )")?;
                    self.leave_nesting();
                    let span = value.span.clone();
                    value = Expr::new(
                        ExprKind::Call {
                            callee: Box::new(value),
                            arguments,
                        },
                        span,
                        self.previous_end(),
                    );
                } else if self.starts_type_application_call() {
                    self.next();
                    let mut arguments = Vec::new();
                    loop {
                        arguments.push(self.type_annotation()?);
                        if !self.matches(&TokenKind::Comma) {
                            break;
                        }
                        self.next();
                    }
                    self.consume_type_close("expected > in type application")?;
                    let span = value.span.clone();
                    value = Expr::new(
                        ExprKind::TypeApply {
                            callee: Box::new(value),
                            arguments,
                        },
                        span,
                        self.previous_end(),
                    );
                } else if self.matches(&TokenKind::LBracket) {
                    let span = self.next().span;
                    self.enter_nesting(span.clone())?;
                    value = self.index_or_slice(value, span)?;
                    self.leave_nesting();
                } else if self.matches(&TokenKind::Dot) {
                    let span = self.next().span;
                    let name = self.next();
                    // Any key may follow `.`, reserved words included.
                    let Some(name) = Self::key_name(&name.kind) else {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected property name",
                            name.span,
                        )
                        .with_end(name.end));
                    };
                    let index = Expr::new(
                        ExprKind::Value(Value::string(name)),
                        span.clone(),
                        self.previous_end(),
                    );
                    value = Expr::new(
                        ExprKind::Index {
                            collection: Box::new(value),
                            index: Box::new(index),
                        },
                        span,
                        self.previous_end(),
                    );
                } else if self.matches(&TokenKind::LBrace) && self.starts_struct_init() {
                    let span = self.next().span;
                    value = self.struct_init(value, span)?;
                } else {
                    break;
                }
            }
            Ok(value)
        })
    }

    fn starts_type_application_call(&self) -> bool {
        if !self.matches(&TokenKind::Less) {
            return false;
        }
        // Only tokens that can appear in a type may lie between `<` and its
        // `>`; any other ends the search, so `i < size) { ... }` is a
        // comparison however far away the next `> (` is.
        let mut depth = 0usize;
        for (offset, token) in self.tokens[self.index..].iter().enumerate() {
            match token.kind {
                TokenKind::Less => depth += 1,
                TokenKind::Greater | TokenKind::ShiftRight => {
                    let closes = if matches!(token.kind, TokenKind::ShiftRight) {
                        2
                    } else {
                        1
                    };
                    if closes > depth {
                        return false;
                    }
                    depth -= closes;
                    if depth == 0 {
                        return matches!(
                            self.tokens
                                .get(self.index + offset + 1)
                                .map(|next| &next.kind),
                            Some(TokenKind::LParen)
                        );
                    }
                }
                // A record type's braces and colons too, as in
                // `assertType<{name: str}>(value)`.
                TokenKind::Name(_)
                | TokenKind::Dot
                | TokenKind::Pipe
                | TokenKind::Comma
                | TokenKind::LBracket
                | TokenKind::RBracket
                | TokenKind::LBrace
                | TokenKind::RBrace
                | TokenKind::Colon
                | TokenKind::Interpolated(_)
                | TokenKind::BytesTemplate(_)
                | TokenKind::Int(_)
                | TokenKind::Minus
                | TokenKind::Fn
                    | TokenKind::Nil
                // A function type's parameters, `fn(str):num`, and a group.
                | TokenKind::LParen
                | TokenKind::RParen => {}
                _ => return false,
            }
        }
        false
    }

    fn index_or_slice(&mut self, collection: Expr, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let start = if self.matches(&TokenKind::Colon) {
                None
            } else {
                Some(Box::new(self.expression()?))
            };
            if self.matches(&TokenKind::Colon) {
                self.next();
                let end = if self.matches(&TokenKind::Colon) || self.matches(&TokenKind::RBracket) {
                    None
                } else {
                    Some(Box::new(self.expression()?))
                };
                let step = if self.matches(&TokenKind::Colon) {
                    self.next();
                    if self.matches(&TokenKind::RBracket) {
                        None
                    } else {
                        Some(Box::new(self.expression()?))
                    }
                } else {
                    None
                };
                self.consume(&TokenKind::RBracket, "expected ]")?;
                return Ok(Expr::new(
                    ExprKind::Slice {
                        collection: Box::new(collection),
                        start,
                        end,
                        step,
                    },
                    span,
                    self.previous_end(),
                ));
            }
            let Some(index) = start else {
                unreachable!("a bracket expression is either a slice or has an index")
            };
            self.consume(&TokenKind::RBracket, "expected ]")?;
            Ok(Expr::new(
                ExprKind::Index {
                    collection: Box::new(collection),
                    index,
                },
                span,
                self.previous_end(),
            ))
        })
    }
    fn call_arguments(&mut self) -> Result<Vec<CallArgument>, SourceError> {
        super::stack::grow(|| {
            let mut arguments = Vec::new();
            let mut has_named = false;
            while !self.matches(&TokenKind::RParen) {
                if self.matches(&TokenKind::Ellipsis) {
                    let spread = self.next();
                    if has_named {
                        return Err(SourceError::at(
                            SourceErrorCode::InvalidArgumentOrder,
                            "spread argument cannot appear after a named argument",
                            spread.span,
                        ));
                    }
                    arguments.push(CallArgument::Spread(self.expression()?));
                } else if let (
                    TokenKind::Name(name),
                    Some(Token {
                        kind: TokenKind::Eq,
                        ..
                    }),
                ) = (self.kind().clone(), self.tokens.get(self.index + 1))
                {
                    self.next();
                    self.next();
                    has_named = true;
                    arguments.push(CallArgument::Named {
                        name,
                        value: self.expression()?,
                    });
                } else {
                    if has_named {
                        return Err(SourceError::at_token(
                            SourceErrorCode::InvalidArgumentOrder,
                            "positional argument cannot appear after a named argument",
                            self.peek(),
                        ));
                    }
                    arguments.push(CallArgument::Positional(self.expression()?));
                }
                if !self.matches(&TokenKind::Comma) {
                    break;
                }
                self.next();
            }
            Ok(arguments)
        })
    }
    fn primary(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let token = self.next();
            let span = token.span.clone();
            let kind = match token.kind {
                TokenKind::Int(value) => ExprKind::Value(Value::Int(value)),
                TokenKind::Float(value) => ExprKind::Value(Value::Float(value)),
                TokenKind::Bytes(value) => ExprKind::Value(Value::Bytes(value.into())),
                TokenKind::Interpolated(parts) => self.interpolated(parts, &span, token.end)?,
                TokenKind::BytesTemplate(parts) => self.bytes_template(parts, &span, token.end)?,
                TokenKind::True => ExprKind::Value(Value::Bool(true)),
                TokenKind::False => ExprKind::Value(Value::Bool(false)),
                TokenKind::Nil => ExprKind::Value(Value::Nil),
                TokenKind::Name(value) => ExprKind::Name(value),
                TokenKind::LParen => {
                    self.enter_nesting(span.clone())?;
                    let value = self.expression()?;
                    self.consume(&TokenKind::RParen, "expected )")?;
                    self.leave_nesting();
                    return Ok(value);
                }
                TokenKind::LBracket => return self.list(span),
                TokenKind::LBrace => return self.map_or_block(span),
                TokenKind::Fn => return self.function(span),
                TokenKind::If => return self.if_expression(span),
                TokenKind::Recur => return self.recur(span),
                TokenKind::Nursery => return self.nursery(span),
                TokenKind::Spawn => return self.spawn(span, false),
                TokenKind::Fork => return self.spawn(span, true),
                TokenKind::Select => return self.select(span),
                TokenKind::Match => return self.match_expression(span),
                _ => {
                    return Err(SourceError::at_token(
                        SourceErrorCode::ExpectedSyntax,
                        "expected expression",
                        &token,
                    ));
                }
            };
            Ok(Expr::new(kind, span, self.previous_end()))
        })
    }
    fn select(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let delimiter = self.consume(&TokenKind::LBrace, "expected { after select")?;
            self.enter_nesting(delimiter.span)?;
            let mut cases = Vec::new();
            self.separators();
            while !self.matches(&TokenKind::RBrace) {
                let token = self.next();
                let case_span = token.span.clone();
                let kind = match token.kind {
                    TokenKind::Name(name) if name == "recv" => {
                        SelectCaseKind::Receive(self.select_header_expression()?)
                    }
                    TokenKind::Name(name) if name == "send" => {
                        let channel = self.select_header_expression()?;
                        self.consume(&TokenKind::Comma, "expected , after select send channel")?;
                        SelectCaseKind::Send {
                            channel,
                            value: Box::new(self.select_header_expression()?),
                        }
                    }
                    TokenKind::Name(name) if name == "after" => {
                        SelectCaseKind::After(self.select_header_expression()?)
                    }
                    TokenKind::Name(name) if name == "await" => {
                        SelectCaseKind::Await(self.select_header_expression()?)
                    }
                    TokenKind::Name(name) if name == "_" => SelectCaseKind::Default,
                    _ => {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected select case",
                            case_span,
                        ));
                    }
                };
                let handler = if self.matches(&TokenKind::Pipeline) {
                    self.next();
                    Some(self.expression()?)
                } else {
                    None
                };
                cases.push(SelectCase { kind, handler });
                self.separators();
            }
            self.consume(&TokenKind::RBrace, "expected } after select cases")?;
            self.leave_nesting();
            Ok(Expr::new(
                ExprKind::Select(cases),
                span,
                self.previous_end(),
            ))
        })
    }
    fn nursery(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            // `limit` is a keyword only here: a nursery body begins with `fn` or
            // `{`, so a name directly after `nursery` can only be `limit`.
            let limit = if matches!(self.kind(), TokenKind::Name(name) if name == "limit") {
                self.next();
                // A following block begins the nursery body rather than a struct
                // initializer applied to the limit expression.
                let previous_match_subject_nesting = self.match_subject_nesting;
                self.match_subject_nesting = Some(self.nesting);
                let limit = self.expression();
                self.match_subject_nesting = previous_match_subject_nesting;
                Some(Box::new(limit?))
            } else {
                None
            };
            let body = match self.kind() {
                TokenKind::Fn => self.primary()?,
                TokenKind::LBrace => {
                    let delimiter = self.next();
                    self.map_or_block(delimiter.span)?
                }
                _ => {
                    return Err(SourceError::at_token(
                        SourceErrorCode::ExpectedSyntax,
                        "nursery expects a function or block",
                        self.peek(),
                    ));
                }
            };
            Ok(Expr::new(
                ExprKind::Nursery {
                    limit,
                    body: Box::new(body),
                },
                span,
                self.previous_end(),
            ))
        })
    }
    /// Whether the next tokens begin a `task var` (or the mistaken
    /// `task val`): `task` is a declaration modifier only directly before
    /// `var` or `val`, and a name everywhere else.
    fn at_task_declaration(&self) -> bool {
        matches!(self.kind(), TokenKind::Name(name) if name == "task")
            && matches!(
                self.tokens.get(self.index + 1).map(|token| &token.kind),
                Some(TokenKind::Var | TokenKind::Val)
            )
    }
    fn spawn(&mut self, span: SourceSpan, fork: bool) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let body = if self.matches(&TokenKind::LBrace) {
                let delimiter = self.next();
                self.map_or_block(delimiter.span)?
            } else {
                // A task nests like a block, which counts its own nesting,
                // and its type, `task<...>`, is as deep as the spawns.
                self.enter_nesting(span.clone())?;
                let body = self.prefix();
                self.leave_nesting();
                body?
            };
            Ok(Expr::new(
                ExprKind::Spawn {
                    body: Box::new(body),
                    fork,
                },
                span,
                self.previous_end(),
            ))
        })
    }
    fn is_newline(&self) -> bool {
        matches!(self.kind(), TokenKind::Sep | TokenKind::BlankSep)
    }
    fn newlines(&mut self) {
        while self.is_newline() {
            self.next();
        }
    }
    /// Consumes the separator after an enum case or struct schema field: one
    /// comma, one or more newlines, or both, with at most one comma. Without
    /// one, the next token must close the braces.
    fn declaration_separator(&mut self, message: &str) -> Result<(), SourceError> {
        let newline_before = self.is_newline();
        self.newlines();
        let comma = self.matches(&TokenKind::Comma);
        if comma {
            self.next();
            self.newlines();
        }
        if newline_before || comma || self.closes_members() {
            Ok(())
        } else {
            Err(SourceError::at_token(
                SourceErrorCode::ExpectedSyntax,
                message,
                self.peek(),
            ))
        }
    }
    /// Consumes the separator after a struct construction or copy field: a
    /// comma, with newlines allowed after it or before the closing brace.
    fn initializer_separator(&mut self) -> Result<(), SourceError> {
        if self.matches(&TokenKind::Comma) {
            self.next();
            self.newlines();
            return Ok(());
        }
        self.newlines();
        if self.closes_members() {
            Ok(())
        } else {
            Err(SourceError::at_token(
                SourceErrorCode::ExpectedSyntax,
                "expected comma between struct fields",
                self.peek(),
            ))
        }
    }
    fn closes_members(&self) -> bool {
        self.matches(&TokenKind::RBrace) || self.matches(&TokenKind::End)
    }
    fn block_after_open(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut values = Vec::new();
            self.separators();
            while !self.matches(&TokenKind::RBrace) {
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                values.push(self.statement()?);
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                if !matches!(self.kind(), TokenKind::RBrace) && !self.is_separator() {
                    return Err(SourceError::at_token(
                        SourceErrorCode::ExpectedSyntax,
                        "expected statement separator",
                        self.peek(),
                    ));
                }
                self.separators();
            }
            self.next();
            self.leave_nesting();
            Ok(Expr::new(
                ExprKind::Block(values),
                span,
                self.previous_end(),
            ))
        })
    }
    fn block(&mut self) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let span = self.consume(&TokenKind::LBrace, "expected {")?.span;
            self.block_after_open(span)
        })
    }
    #[allow(clippy::too_many_lines)]
    fn function(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let mut type_parameters = Vec::new();
            let mut type_bounds = Vec::new();
            if self.matches(&TokenKind::Less) {
                self.next();
                loop {
                    let token = self.next();
                    let TokenKind::Name(name) = token.kind else {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected type parameter",
                            token.span,
                        )
                        .with_end(token.end));
                    };
                    type_parameters.push(name);
                    // A bound, `T:{x: num}`, which `T` must conform to.
                    type_bounds.push(if self.matches(&TokenKind::Colon) {
                        self.next();
                        Some(self.type_annotation()?)
                    } else {
                        None
                    });
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                }
                self.consume(&TokenKind::Greater, "expected > after type parameters")?;
            }
            if type_bounds.iter().all(Option::is_none) {
                type_bounds.clear();
            }
            self.consume(&TokenKind::LParen, "expected (")?;
            let mut parameters = Vec::new();
            let mut has_variadic = false;
            if !self.matches(&TokenKind::RParen) {
                loop {
                    let mut tags = Vec::new();
                    while self.matches(&TokenKind::At) {
                        tags.push(self.tag()?);
                        self.separators();
                    }
                    let variadic = if self.matches(&TokenKind::Ellipsis) {
                        let token = self.next();
                        if has_variadic {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidParameters,
                                "function can have only one variadic parameter",
                                token.span,
                            )
                            .with_end(token.end));
                        }
                        true
                    } else {
                        false
                    };
                    let token = self.next();
                    let TokenKind::Name(name) = token.kind else {
                        return Err(Self::expected_name(&token, "expected parameter name"));
                    };
                    let discard = name == "_";
                    let name = if discard {
                        format!("<discard parameter {}>", parameters.len())
                    } else {
                        name
                    };
                    let annotation = if self.matches(&TokenKind::Colon) {
                        self.next();
                        Some(self.type_annotation()?)
                    } else {
                        None
                    };
                    let default = if self.matches(&TokenKind::Eq) {
                        self.next();
                        Some(self.expression()?)
                    } else {
                        None
                    };
                    if variadic && default.is_some() {
                        return Err(SourceError::at(
                            SourceErrorCode::InvalidParameters,
                            "variadic parameters cannot have defaults",
                            token.span,
                        )
                        .with_end(token.end));
                    }
                    parameters.push(Parameter {
                        name,
                        discard,
                        tags,
                        annotation,
                        default,
                        variadic,
                    });
                    has_variadic |= variadic;
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                    if self.matches(&TokenKind::RParen) {
                        break;
                    }
                    if has_variadic {
                        return Err(SourceError::at_token(
                            SourceErrorCode::InvalidParameters,
                            "variadic parameter must be final",
                            self.peek(),
                        ));
                    }
                }
            }
            self.consume(&TokenKind::RParen, "expected )")?;
            let return_annotation = if self.matches(&TokenKind::Colon) {
                self.next();
                Some(self.type_annotation()?)
            } else {
                None
            };
            let body = if self.matches(&TokenKind::Match) {
                let match_span = self.next().span;
                if !self.matches(&TokenKind::LBrace) {
                    return Err(self.expected_token(
                    &TokenKind::LBrace,
                    "a function's `match` body matches its arguments and takes no subject: write `fn(x) match { ... }`, or `fn(x) { match x { ... } }`",
                ));
                }
                let subject = if parameters.len() == 1 {
                    Expr::new(
                        ExprKind::Name(parameters[0].name.clone()),
                        match_span.clone(),
                        self.previous_end(),
                    )
                } else {
                    Expr::new(
                        ExprKind::List(
                            parameters
                                .iter()
                                .map(|parameter| {
                                    ListElement::Value(Expr::new(
                                        ExprKind::Name(parameter.name.clone()),
                                        match_span.clone(),
                                        self.previous_end(),
                                    ))
                                })
                                .collect(),
                        ),
                        match_span.clone(),
                        self.previous_end(),
                    )
                };
                self.match_cases(Some(Box::new(subject)), match_span)?
            } else {
                self.block()?
            };
            Ok(Expr::new(
                ExprKind::Function {
                    type_parameters,
                    type_bounds,
                    parameters,
                    return_annotation,
                    body: Box::new(body),
                },
                span,
                self.previous_end(),
            ))
        })
    }
    fn recur(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let delimiter = self.consume(&TokenKind::LParen, "expected (")?;
            self.enter_nesting(delimiter.span)?;
            let arguments = self.call_arguments()?;
            self.consume(&TokenKind::RParen, "expected )")?;
            self.leave_nesting();
            Ok(Expr::new(
                ExprKind::Recur(arguments),
                span,
                self.previous_end(),
            ))
        })
    }
    fn if_expression(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            self.consume(&TokenKind::LParen, "expected (")?;
            let condition = self.expression()?;
            self.consume(&TokenKind::RParen, "expected )")?;
            let then_branch = self.block()?;
            // No expression begins with `else`, so one on a following line
            // continues this `if` rather than starting a new expression.
            let mut ahead = self.index;
            while matches!(
                self.tokens[ahead].kind,
                TokenKind::Sep | TokenKind::BlankSep
            ) {
                ahead += 1;
            }
            if matches!(self.tokens[ahead].kind, TokenKind::Else) {
                self.index = ahead;
            }
            let else_branch = if self.matches(&TokenKind::Else) {
                self.next();
                Some(Box::new(if self.matches(&TokenKind::If) {
                    let token = self.next();
                    self.chained(&token.span.clone(), |parser| {
                        parser.if_expression(token.span)
                    })?
                } else {
                    self.block()?
                }))
            } else {
                None
            };
            Self::bounded(Expr::new(
                ExprKind::If {
                    condition: Box::new(condition),
                    then_branch: Box::new(then_branch),
                    else_branch,
                },
                span,
                self.previous_end(),
            ))
        })
    }
}

/// Adds the field of the `${...}` holding `tokens` to `layout`, and returns
/// the tokens before its type.
fn typed_field(
    layout: &mut PackLayout,
    mut tokens: Vec<Token>,
    span: &SourceSpan,
) -> Result<Vec<Token>, SourceError> {
    // The type follows the last `:` outside any bracket.
    let mut depth = 0_usize;
    let mut colon = None;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LParen | TokenKind::LBracket | TokenKind::LBrace | TokenKind::LExactMap => {
                depth += 1;
            }
            TokenKind::RParen | TokenKind::RBracket | TokenKind::RBrace | TokenKind::RExactMap => {
                depth = depth.saturating_sub(1);
            }
            TokenKind::Colon if depth == 0 => colon = Some(index),
            _ => (),
        }
    }
    let Some(colon) = colon else {
        return Err(SourceError::at(
            SourceErrorCode::InvalidByteLiteral,
            "a field in a byte literal needs a type, such as `${x:u8}`",
            span.clone(),
        ));
    };
    let mut after = tokens.split_off(colon);
    let colon = after.remove(0);
    let mut words = after.iter().filter(|token| {
        !matches!(
            token.kind,
            TokenKind::Sep | TokenKind::BlankSep | TokenKind::End
        )
    });
    let named = match (words.next(), words.next()) {
        (Some(token), None) => match &token.kind {
            TokenKind::Name(name) => layout.field(name),
            _ => false,
        },
        _ => false,
    };
    if !named {
        let types = PackLayout::field_types().collect::<Vec<_>>().join(", ");
        return Err(SourceError::at_token(
            SourceErrorCode::InvalidByteLiteral,
            format!("expected a field type after `:`, one of {types}"),
            &colon,
        ));
    }
    // What is before the type ends where the `:` was.
    tokens.push(Token {
        kind: TokenKind::End,
        ..colon
    });
    Ok(tokens)
}
