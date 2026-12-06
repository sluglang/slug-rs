use super::{
    SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange,
    ast::{
        Binary, CallArgument, CasePattern, Expr, ExprKind, ListElement, MapPatternKey, MatchCase,
        Parameter, Pattern, Prefix, RestPattern, SelectCase, SelectCaseKind, StringPart,
        StructSchemaField, Tag, Token, TokenKind, TypeAnnotation,
    },
};
use slug_vm::{DeferMode, SourceSpan, Value};

/// Stateful parser for the source front end.
const STRUCT_FIELD_SEPARATOR: &str = "expected comma or newline between struct fields";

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

enum DocumentationPrefix {
    Declaration(String),
    Module { content: String, span: SourceSpan },
    None,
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
            let mut parser = Self::new(tokens);
            parser.interpolations = self.interpolations;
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
            named.push(StringPart::Name(name));
        }
        block.push(Expr::new(ExprKind::Interpolate(named), span.clone(), end));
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
    /// An error for match cases not separated by a newline or `;`. A `,`,
    /// which other languages use, can only mean a separator here, so it is
    /// replaced; otherwise a `;` is likely what is missing.
    fn missing_case_separator(&self) -> SourceError {
        let token = self.peek();
        let comma = matches!(token.kind, TokenKind::Comma);
        let message = if comma {
            "match cases are separated by a newline or `;`, not `,`"
        } else {
            "match cases are separated by a newline or `;`"
        };
        let error = SourceError::at_token(SourceErrorCode::ExpectedSyntax, message, token);
        if comma {
            error.with_fix(
                "replace `,` with `;`",
                SourceEdit {
                    range: SourceRange {
                        start: SourcePosition {
                            line: token.span.line,
                            column: token.span.column,
                        },
                        end: token.end,
                    },
                    text: ";".into(),
                },
            )
        } else {
            let at = self.previous_end();
            error.with_suggestion(
                "insert `;`",
                SourceEdit {
                    range: SourceRange { start: at, end: at },
                    text: ";".into(),
                },
            )
        }
    }
    /// An error for each `|` between a match case's patterns, which other
    /// languages use for alternatives, at the first, with one fix that
    /// writes the `,` Slug uses for all of them; with `last`, one after a
    /// guard, where the parse cannot go on.
    fn pattern_alternative_pipes(&self, last: Option<Token>) -> SourceError {
        let pipes = self
            .pipe_alternatives
            .iter()
            .cloned()
            .chain(last)
            .collect::<Vec<_>>();
        let first = &pipes[0];
        let message = if pipes.len() == 1 {
            "alternative match patterns are separated by `,`, not `|`, as in `\"+\", \"-\" => ...`"
                .to_string()
        } else {
            format!(
                "alternative match patterns are separated by `,`, not `|`, as in \
                 `\"+\", \"-\" => ...`; `|` separates them in {} places",
                pipes.len()
            )
        };
        let mut error = SourceError::at_token(SourceErrorCode::ExpectedSyntax, message, first);
        error.expected = Some(TokenKind::Arrow.describe().into());
        let edits = pipes
            .iter()
            .map(|pipe| SourceEdit {
                range: SourceRange {
                    start: SourcePosition {
                        line: pipe.span.line,
                        column: pipe.span.column,
                    },
                    end: pipe.end,
                },
                text: ",".into(),
            })
            .collect();
        let fix = if pipes.len() == 1 {
            "replace `|` with `,`"
        } else {
            "replace each `|` with `,`"
        };
        error.with_fix_edits(fix, edits)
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
        super::copy_removal::reject_copies(&expressions, &self.tokens)?;
        Ok(expressions)
    }

    #[allow(clippy::too_many_lines)]
    fn statement(&mut self) -> Result<Expr, SourceError> {
        let expression = super::stack::grow(|| {
            let documentation = match self.documentation_prefix()? {
                DocumentationPrefix::Declaration(content) => Some(content),
                DocumentationPrefix::Module { content, span } => {
                    return Ok(Expr::new(
                        ExprKind::Documentation(content),
                        span,
                        self.previous_end(),
                    ));
                }
                DocumentationPrefix::None => None,
            };
            let mut tags = Vec::new();
            while self.matches(&TokenKind::At) {
                tags.push(self.tag()?);
                self.separators();
            }
            let exported = if self.matches(&TokenKind::Export) {
                if self.nesting != 0 {
                    return Err(SourceError::at_token(
                        SourceErrorCode::TopLevelOnly,
                        "export declarations are only valid at top level",
                        self.peek(),
                    ));
                }
                self.next();
                true
            } else {
                false
            };
            if (documentation.is_some() || !tags.is_empty())
                && !(matches!(
                    self.kind(),
                    TokenKind::Val
                        | TokenKind::Var
                        | TokenKind::Foreign
                        | TokenKind::Resource
                        | TokenKind::Enum
                ) || matches!(self.kind(), TokenKind::Name(name) if name == "type")
                    || self.at_task_declaration())
            {
                return Err(SourceError::at_token(
                    SourceErrorCode::InvalidDocumentation,
                    "documentation blocks and tags must prefix a val, var, foreign, resource, or enum declaration",
                    self.peek(),
                ));
            }
            if self.matches(&TokenKind::NotImplemented) {
                let span = self.next().span;
                return Ok(Expr::new(
                    ExprKind::NotImplemented,
                    span,
                    self.previous_end(),
                ));
            }
            if matches!(self.kind(), TokenKind::Return) {
                let span = self.next().span;
                let value = self.expression()?;
                return Ok(Expr::new(
                    ExprKind::Return {
                        value: Box::new(value),
                    },
                    span,
                    self.previous_end(),
                ));
            }
            if matches!(self.kind(), TokenKind::Throw) {
                let span = self.next().span;
                let value = self.expression()?;
                return Ok(Expr::new(
                    ExprKind::Throw {
                        value: Box::new(value),
                    },
                    span,
                    self.previous_end(),
                ));
            }
            if matches!(self.kind(), TokenKind::Defer) {
                let span = self.next().span;
                let (mode, error_name) = if self.matches(&TokenKind::Onsuccess) {
                    self.next();
                    (DeferMode::Success, None)
                } else if self.matches(&TokenKind::Onerror) {
                    self.next();
                    self.consume(&TokenKind::LParen, "expected ( after onerror")?;
                    let token = self.next();
                    let TokenKind::Name(name) = token.kind else {
                        return Err(Self::expected_name(&token, "expected error binding name"));
                    };
                    // What a handler catches may be anything thrown: it is
                    // matched where it is used, not annotated.
                    if matches!(self.kind(), TokenKind::Colon) {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            format!(
                                "an `onerror` binding takes no type: it is whatever was thrown, \
                                 so match it by its shape, as `match {name} {{ {{type: t:str}} => \
                                 ...; _ => throw {name} }}`"
                            ),
                            self.peek().span.clone(),
                        ));
                    }
                    self.consume(&TokenKind::RParen, "expected ) after error binding")?;
                    (DeferMode::Error, Some(name))
                } else {
                    (DeferMode::Always, None)
                };
                let value = self.expression()?;
                return Ok(Expr::new(
                    ExprKind::Defer {
                        value: Box::new(value),
                        mode,
                        error_name,
                    },
                    span,
                    self.previous_end(),
                ));
            }
            let task = if self.at_task_declaration() {
                let modifier = self.next();
                if self.matches(&TokenKind::Val) {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "`task val` is not a declaration: a `val` never changes, so every task already shares it; `task` applies only to `task var`",
                        modifier.span,
                    )
                    .with_end(self.peek().end));
                }
                if self.nesting != 0 {
                    return Err(SourceError::at(
                        SourceErrorCode::TopLevelOnly,
                        "`task var` declarations are only valid at module top level",
                        modifier.span,
                    )
                    .with_end(self.peek().end));
                }
                true
            } else {
                false
            };
            if matches!(self.kind(), TokenKind::Val | TokenKind::Var) {
                let mutable = matches!(self.next().kind, TokenKind::Var);
                if self.matches(&TokenKind::Eq) {
                    return Err(SourceError::at_token(
                        SourceErrorCode::ExpectedSyntax,
                        "expected binding name",
                        self.peek(),
                    ));
                }
                let pattern = self.pattern()?;
                let annotation = if self.matches(&TokenKind::Colon) {
                    self.next();
                    Some(self.type_annotation()?)
                } else {
                    None
                };
                self.consume(&TokenKind::Eq, "expected =")?;
                let value = self.expression()?;
                let span = value.span.clone();
                return Ok(Expr::new(
                    ExprKind::Declare {
                        mutable,
                        task,
                        exported,
                        pattern,
                        documentation,
                        tags,
                        annotation,
                        value: Box::new(value),
                    },
                    span,
                    self.previous_end(),
                ));
            }
            if self.matches(&TokenKind::Foreign) {
                return self.foreign_declaration(exported, documentation, tags);
            }
            if self.matches(&TokenKind::Resource) {
                let span = self.next().span;
                if self.nesting != 0 {
                    return Err(SourceError::at(
                        SourceErrorCode::TopLevelOnly,
                        "resource declarations are only valid at top level",
                        span,
                    ));
                }
                let token = self.next();
                let TokenKind::Name(name) = token.kind else {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected resource type name",
                        token.span,
                    )
                    .with_end(token.end));
                };
                return Ok(Expr::new(
                    ExprKind::Resource {
                        exported,
                        name,
                        documentation,
                        tags,
                    },
                    span,
                    self.previous_end(),
                ));
            }
            if self.matches(&TokenKind::Enum) {
                let span = self.next().span;
                if self.nesting != 0 {
                    return Err(SourceError::at(
                        SourceErrorCode::TopLevelOnly,
                        "enum declarations are only valid at top level",
                        span,
                    ));
                }
                let token = self.next();
                let TokenKind::Name(name) = token.kind else {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected enum type name",
                        token.span,
                    )
                    .with_end(token.end));
                };
                let type_parameters = if self.matches(&TokenKind::Less) {
                    self.alias_type_parameters()?
                } else {
                    Vec::new()
                };
                self.consume(&TokenKind::LBrace, "expected { after enum name")?;
                self.newlines();
                let mut cases = Vec::new();
                let mut payloads = Vec::new();
                while !self.matches(&TokenKind::RBrace) {
                    if self.matches(&TokenKind::End) {
                        return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                    }
                    let token = self.next();
                    let TokenKind::Name(case) = token.kind else {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected enum case name",
                            token.span,
                        )
                        .with_end(token.end));
                    };
                    if cases.contains(&case) {
                        return Err(SourceError::at(
                            SourceErrorCode::DuplicateName,
                            format!("duplicate enum case `{case}`"),
                            token.span,
                        )
                        .with_end(token.end));
                    }
                    // A payload's fields follow its case name on the same line.
                    if self.matches(&TokenKind::LBrace) {
                        payloads.push((case.clone(), self.schema_fields()?));
                    }
                    cases.push(case);
                    self.declaration_separator("expected comma or newline between enum cases")?;
                }
                self.next();
                if cases.is_empty() {
                    return Err(SourceError::at(
                        SourceErrorCode::EmptyEnum,
                        "enum must declare at least one case",
                        span,
                    ));
                }
                return Ok(Expr::new(
                    ExprKind::Enum {
                        exported,
                        name,
                        cases,
                        type_parameters,
                        payloads,
                        documentation,
                        tags,
                    },
                    span,
                    self.previous_end(),
                ));
            }
            if matches!(self.kind(), TokenKind::Name(name) if name == "type") {
                let span = self.next().span;
                if self.nesting != 0 {
                    return Err(SourceError::at(
                        SourceErrorCode::TopLevelOnly,
                        "type aliases are only valid at top level",
                        span,
                    ));
                }
                // A type has no runtime declaration for tags to describe. Its
                // documentation is for readers of the source.
                if !tags.is_empty() {
                    return Err(SourceError::at_token(
                        SourceErrorCode::InvalidDocumentation,
                        "tags cannot prefix a type alias",
                        self.peek(),
                    ));
                }
                let token = self.next();
                let TokenKind::Name(name) = token.kind else {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected type alias name",
                        token.span,
                    )
                    .with_end(token.end));
                };
                let parameters = if self.matches(&TokenKind::Less) {
                    self.alias_type_parameters()?
                } else {
                    Vec::new()
                };
                self.consume(&TokenKind::Eq, "expected = after type alias name")?;
                let annotation = self.type_annotation()?;
                return Ok(Expr::new(
                    ExprKind::TypeAlias {
                        exported,
                        name,
                        parameters,
                        annotation,
                    },
                    span,
                    self.previous_end(),
                ));
            }
            self.expression()
        })?;
        Self::bounded(expression)
    }

    /// A type alias's type parameters, from `<` to `>`: at least one name,
    /// each once.
    fn alias_type_parameters(&mut self) -> Result<Vec<String>, SourceError> {
        self.next();
        let mut parameters = Vec::new();
        loop {
            let token = self.next();
            let TokenKind::Name(name) = token.kind else {
                return Err(SourceError::at(
                    SourceErrorCode::ExpectedSyntax,
                    "expected type parameter name",
                    token.span,
                )
                .with_end(token.end));
            };
            if parameters.contains(&name) {
                return Err(SourceError::at(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate type parameter `{name}`"),
                    token.span,
                )
                .with_end(token.end));
            }
            parameters.push(name);
            if !self.matches(&TokenKind::Comma) {
                break;
            }
            self.next();
        }
        self.consume(&TokenKind::Greater, "expected > after type parameters")?;
        Ok(parameters)
    }

    #[allow(clippy::too_many_lines)]
    fn foreign_declaration(
        &mut self,
        exported: bool,
        documentation: Option<String>,
        tags: Vec<Tag>,
    ) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let span = self.next().span;
            if self.nesting != 0 {
                return Err(SourceError::at(
                    SourceErrorCode::TopLevelOnly,
                    "foreign declarations are only valid at top level",
                    span,
                ));
            }
            let name = self.next();
            let TokenKind::Name(name) = name.kind.clone() else {
                return Err(Self::expected_name(
                    &name,
                    "expected foreign declaration name",
                ));
            };
            self.consume(&TokenKind::Eq, "expected = after foreign declaration name")?;
            self.consume(&TokenKind::Fn, "expected fn in foreign declaration")?;
            let mut type_parameters = Vec::new();
            if self.matches(&TokenKind::Less) {
                self.next();
                loop {
                    let parameter = self.next();
                    let TokenKind::Name(parameter) = parameter.kind else {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected type parameter name",
                            parameter.span,
                        ));
                    };
                    type_parameters.push(parameter);
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                }
                self.consume(&TokenKind::Greater, "expected > after type parameters")?;
            }
            self.consume(&TokenKind::LParen, "expected ( after foreign fn")?;
            let mut parameters = Vec::new();
            let mut has_variadic = false;
            while !self.matches(&TokenKind::RParen) {
                let variadic = if self.matches(&TokenKind::Ellipsis) {
                    if has_variadic {
                        return Err(SourceError::at(
                            SourceErrorCode::InvalidParameters,
                            "function can have only one variadic parameter",
                            self.next().span,
                        ));
                    }
                    self.next();
                    true
                } else {
                    false
                };
                let parameter = self.next();
                let TokenKind::Name(name) = parameter.kind else {
                    return Err(Self::expected_name(&parameter, "expected parameter name"));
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
                        parameter.span,
                    ));
                }
                parameters.push(Parameter {
                    name,
                    discard: false,
                    tags: Vec::new(),
                    annotation,
                    default,
                    variadic,
                });
                has_variadic |= variadic;
                if !self.matches(&TokenKind::Comma) {
                    break;
                }
                self.next();
                if has_variadic && !self.matches(&TokenKind::RParen) {
                    return Err(SourceError::at_token(
                        SourceErrorCode::InvalidParameters,
                        "variadic parameter must be final",
                        self.peek(),
                    ));
                }
            }
            self.consume(&TokenKind::RParen, "expected ) after foreign parameters")?;
            let return_annotation = if self.matches(&TokenKind::Colon) {
                self.next();
                Some(self.type_annotation()?)
            } else {
                None
            };
            Ok(Expr::new(
                ExprKind::Foreign {
                    exported,
                    name,
                    documentation,
                    tags,
                    signature: Box::new(super::ast::ForeignSignature {
                        type_parameters,
                        parameters,
                        return_annotation,
                    }),
                },
                span,
                self.previous_end(),
            ))
        })
    }

    fn documentation_prefix(&mut self) -> Result<DocumentationPrefix, SourceError> {
        if let TokenKind::Documentation(content) = self.kind() {
            if self.nesting != 0 {
                return Err(SourceError::at_token(
                    SourceErrorCode::InvalidDocumentation,
                    "documentation blocks are only valid at top level",
                    self.peek(),
                ));
            }
            let content = content.clone();
            let span = self.next().span;
            let separator_start = self.index;
            let mut has_blank_separator = false;
            let mut separators = 0;
            while self.is_separator() {
                has_blank_separator |= self.matches(&TokenKind::BlankSep);
                self.next();
                separators += 1;
            }
            if has_blank_separator || separators >= 2 {
                self.index = separator_start;
                Ok(DocumentationPrefix::Module { content, span })
            } else {
                Ok(DocumentationPrefix::Declaration(content))
            }
        } else {
            Ok(DocumentationPrefix::None)
        }
    }

    fn tag(&mut self) -> Result<Tag, SourceError> {
        super::stack::grow(|| {
            self.next();
            let token = self.next();
            let name = match token.kind {
                TokenKind::Name(name) => name,
                TokenKind::Export => "export".into(),
                _ => {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected tag name",
                        token.span,
                    )
                    .with_end(token.end));
                }
            };
            let mut arguments = Vec::new();
            if self.matches(&TokenKind::LParen) {
                self.next();
                if !self.matches(&TokenKind::RParen) {
                    loop {
                        arguments.push(self.expression()?);
                        if !self.matches(&TokenKind::Comma) {
                            break;
                        }
                        self.next();
                        if self.matches(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                self.consume(&TokenKind::RParen, "expected ) after tag arguments")?;
            }
            Ok(Tag { name, arguments })
        })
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
}

const MAX_PARSE_NESTING: usize = 256;

/// The deepest expression tree the parser builds: an `else if` chain or an
/// operator chain adds a level per link without nesting. Compiler passes
/// grow their stack as they recurse (see `stack`), but dropping a tree does
/// not, and a 2 MiB debug-build thread drops trees over 10,000 levels deep.
const MAX_EXPRESSION_DEPTH: u32 = 4096;

impl Parser {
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
                let right = if matches!(operator, Binary::Prepend | Binary::Coalesce) {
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
                } else if self.matches(&TokenKind::Copy) {
                    let span = self.next().span;
                    self.consume(&TokenKind::LBrace, "expected { after copy")?;
                    value = self.struct_copy(value, span)?;
                } else {
                    break;
                }
            }
            Ok(value)
        })
    }

    /// Consumes the `>` closing a type's arguments. The lexer reads `>>` as
    /// one shift token, so in `list<list<str>>` it is split: the first `>`
    /// closes the inner type and the second remains for the outer one.
    fn consume_type_close(&mut self, message: &str) -> Result<Token, SourceError> {
        if !self.matches(&TokenKind::ShiftRight) {
            return self.consume(&TokenKind::Greater, message);
        }
        let shift = self.peek().clone();
        let mut rest = shift.clone();
        rest.kind = TokenKind::Greater;
        rest.span.column += 1;
        self.tokens[self.index] = rest;
        Ok(Token {
            kind: TokenKind::Greater,
            end: SourcePosition {
                line: shift.span.line,
                column: shift.span.column + 1,
            },
            span: shift.span,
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
                | TokenKind::Int(_)
                | TokenKind::Minus
                | TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Nil => {}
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
                TokenKind::Struct => return self.struct_schema(span),
                TokenKind::Copy => return Err(self.prefix_copy(&token)),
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
    fn starts_struct_init(&self) -> bool {
        if self.match_subject_nesting != Some(self.nesting) {
            return true;
        }
        let mut depth = 0usize;
        for token in &self.tokens[self.index..] {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                TokenKind::Arrow if depth == 1 => return false,
                _ => {}
            }
        }
        matches!(
            (
                self.tokens.get(self.index + 1).map(|token| &token.kind),
                self.tokens.get(self.index + 2).map(|token| &token.kind),
            ),
            (Some(TokenKind::Name(_)), Some(TokenKind::Colon))
        )
    }
    fn struct_schema(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let type_parameters = if self.matches(&TokenKind::Less) {
                self.alias_type_parameters()?
            } else {
                Vec::new()
            };
            let fields = self.schema_fields()?;
            Ok(Expr::new(
                ExprKind::StructSchema(fields, type_parameters),
                span,
                self.previous_end(),
            ))
        })
    }
    /// A schema's braced field list, as a struct expression or an enum
    /// payload writes it.
    fn schema_fields(&mut self) -> Result<Vec<StructSchemaField>, SourceError> {
        super::stack::grow(|| {
            let delimiter = self.consume(&TokenKind::LBrace, "expected { after struct")?;
            self.enter_nesting(delimiter.span)?;
            let mut fields = Vec::new();
            self.newlines();
            while !self.matches(&TokenKind::RBrace) {
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                let token = self.next();
                let Some(name) = Self::key_name(&token.kind) else {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected struct field name",
                        token.span,
                    )
                    .with_end(token.end));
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
                fields.push(StructSchemaField {
                    name,
                    annotation,
                    default,
                });
                self.declaration_separator(STRUCT_FIELD_SEPARATOR)?;
            }
            self.next();
            self.leave_nesting();
            Ok(fields)
        })
    }
    fn struct_init(&mut self, schema: Expr, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let fields = self.struct_fields(&span)?;
            Ok(Expr::new(
                ExprKind::StructInit {
                    schema: Box::new(schema),
                    fields,
                },
                span,
                self.previous_end(),
            ))
        })
    }
    /// An error for `copy` written before the value it copies, as in other
    /// languages' prefix forms. When `copy value { fields }` follows, the
    /// value parses as a struct construction, and moving `copy` after it is
    /// the one reading, so that is offered as a fix.
    fn prefix_copy(&mut self, copy: &Token) -> SourceError {
        let error = SourceError::at_token(
            SourceErrorCode::ExpectedSyntax,
            "`copy` is removed; `value + { field: new }` sets a struct's fields",
            copy,
        );
        let start = self.peek().span.clone();
        let Ok(Expr {
            kind: ExprKind::StructInit { schema, .. },
            ..
        }) = self.postfix()
        else {
            return error;
        };
        error.with_fix_edits(
            "write `value + { ... }`",
            vec![
                SourceEdit {
                    range: SourceRange {
                        start: SourcePosition {
                            line: copy.span.line,
                            column: copy.span.column,
                        },
                        end: SourcePosition {
                            line: start.line,
                            column: start.column,
                        },
                    },
                    text: String::new(),
                },
                SourceEdit {
                    range: SourceRange {
                        start: schema.end,
                        end: schema.end,
                    },
                    text: " +".into(),
                },
            ],
        )
    }
    fn struct_copy(&mut self, value: Expr, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let fields = self.struct_fields(&span)?;
            Ok(Expr::new(
                ExprKind::StructCopy {
                    value: Box::new(value),
                    fields,
                },
                span,
                self.previous_end(),
            ))
        })
    }
    fn struct_fields(&mut self, span: &SourceSpan) -> Result<Vec<(String, Expr)>, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut fields = Vec::new();
            self.newlines();
            while !self.matches(&TokenKind::RBrace) {
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                let token = self.next();
                let Some(name) = Self::key_name(&token.kind) else {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected struct field name",
                        token.span,
                    )
                    .with_end(token.end));
                };
                self.consume(&TokenKind::Colon, "expected : after struct field name")?;
                fields.push((name, self.expression()?));
                self.initializer_separator()?;
            }
            self.next();
            self.leave_nesting();
            Ok(fields)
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
    fn list(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut values = Vec::new();
            if !self.matches(&TokenKind::RBracket) {
                loop {
                    if self.matches(&TokenKind::Ellipsis) {
                        self.next();
                        values.push(ListElement::Spread(self.expression()?));
                    } else {
                        values.push(ListElement::Value(self.expression()?));
                    }
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                    if self.matches(&TokenKind::RBracket) {
                        break;
                    }
                }
            }
            self.consume(&TokenKind::RBracket, "expected ]")?;
            self.leave_nesting();
            Ok(Expr::new(ExprKind::List(values), span, self.previous_end()))
        })
    }
    fn map_or_block(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            if self.matches(&TokenKind::RBrace) {
                self.next();
                return Ok(Expr::new(
                    ExprKind::Map(Vec::new()),
                    span,
                    self.previous_end(),
                ));
            }
            let first_entry = self.next_non_separator_index();
            let colon_at = |index: usize| {
                matches!(
                    self.tokens.get(index).map(|token| &token.kind),
                    Some(TokenKind::Colon)
                )
            };
            let map = (self.tokens.get(first_entry).is_some_and(|token| {
                matches!(token.kind, TokenKind::Interpolated(_))
                    || Self::key_name(&token.kind).is_some()
            }) && colon_at(first_entry + 1))
                || self
                    .literal_key_at(first_entry)
                    .is_some_and(|(_, count)| colon_at(first_entry + count))
                || self.starts_computed_map_key(first_entry);
            if map {
                self.map(span)
            } else {
                self.block_after_open(span)
            }
        })
    }
    fn next_non_separator_index(&self) -> usize {
        self.tokens[self.index..]
            .iter()
            .position(|token| {
                !matches!(
                    token.kind,
                    TokenKind::Sep | TokenKind::BlankSep | TokenKind::Semicolon
                )
            })
            .map_or(self.index, |offset| self.index + offset)
    }
    fn starts_computed_map_key(&self, index: usize) -> bool {
        if !matches!(
            self.tokens.get(index).map(|token| &token.kind),
            Some(TokenKind::LBracket)
        ) {
            return false;
        }
        let mut depth = 0usize;
        for (offset, token) in self.tokens[index..].iter().enumerate() {
            match token.kind {
                TokenKind::LBracket => depth += 1,
                TokenKind::RBracket => {
                    depth -= 1;
                    if depth == 0 {
                        return matches!(
                            self.tokens.get(index + offset + 1).map(|token| &token.kind),
                            Some(TokenKind::Colon)
                        );
                    }
                }
                _ => {}
            }
        }
        false
    }
    fn map(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut entries = Vec::new();
            self.separators();
            loop {
                let key = if let Some(key) = self.literal_key() {
                    key
                } else if self.matches(&TokenKind::LBracket) {
                    self.next();
                    let key = self.expression()?;
                    self.consume(&TokenKind::RBracket, "expected ]")?;
                    key
                } else {
                    let token = self.next();
                    let kind = match token.kind {
                        ref kind if Self::key_name(kind).is_some() => ExprKind::Value(
                            Value::string(Self::key_name(kind).expect("checked above")),
                        ),
                        TokenKind::Interpolated(parts) => {
                            self.interpolated(parts, &token.span, token.end)?
                        }
                        _ => {
                            return Err(SourceError::at(
                                SourceErrorCode::ExpectedSyntax,
                                "expected map key",
                                token.span,
                            )
                            .with_end(token.end));
                        }
                    };
                    Expr::new(kind, token.span, self.previous_end())
                };
                self.consume(&TokenKind::Colon, "expected :")?;
                let value = self.expression()?;
                entries.push((key, value));
                self.separators();
                if !self.matches(&TokenKind::Comma) {
                    break;
                }
                self.next();
                self.separators();
                if self.matches(&TokenKind::RBrace) {
                    break;
                }
            }
            self.consume(&TokenKind::RBrace, "expected }")?;
            self.leave_nesting();
            Ok(Expr::new(ExprKind::Map(entries), span, self.previous_end()))
        })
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
    fn match_expression(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let previous = self.match_subject_nesting.replace(self.nesting);
            let subject = if self.matches(&TokenKind::LBrace) {
                Ok(None)
            } else {
                self.expression().map(|subject| Some(Box::new(subject)))
            };
            self.match_subject_nesting = previous;
            let subject = subject?;
            self.match_cases(subject, span)
        })
    }
    fn match_cases(
        &mut self,
        subject: Option<Box<Expr>>,
        span: SourceSpan,
    ) -> Result<Expr, SourceError> {
        super::stack::grow(|| {
            let delimiter = self.consume(&TokenKind::LBrace, "expected { after match subject")?;
            self.enter_nesting(delimiter.span)?;
            let mut cases = Vec::new();
            self.separators();
            while !self.matches(&TokenKind::RBrace) {
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                let start = self.position();
                let mut patterns = vec![self.case_pattern()?];
                while self.matches(&TokenKind::Comma) || self.matches(&TokenKind::Pipe) {
                    if self.matches(&TokenKind::Pipe) {
                        self.pipe_alternatives.push(self.peek().clone());
                    }
                    self.next();
                    patterns.push(self.case_pattern()?);
                }
                let guard = if self.matches(&TokenKind::If) {
                    self.next();
                    Some(self.expression()?)
                } else {
                    None
                };
                if self.matches(&TokenKind::Pipe) {
                    return Err(self.pattern_alternative_pipes(Some(self.peek().clone())));
                }
                let case_span = self
                    .consume(&TokenKind::Arrow, "expected => after match pattern")?
                    .span;
                let value = self.statement()?;
                cases.push(MatchCase {
                    patterns,
                    guard,
                    start,
                    end: value.end,
                    value,
                    span: case_span,
                });
                if self.matches(&TokenKind::End) {
                    return Err(self.expected_token(&TokenKind::RBrace, "expected }"));
                }
                if !matches!(self.kind(), TokenKind::RBrace) && !self.is_separator() {
                    return Err(self.missing_case_separator());
                }
                self.separators();
            }
            self.next();
            self.leave_nesting();
            Ok(Expr::new(
                ExprKind::Match { subject, cases },
                span,
                self.previous_end(),
            ))
        })
    }
    fn case_pattern(&mut self) -> Result<CasePattern, SourceError> {
        super::stack::grow(|| {
            let pattern = self.pattern()?;
            let constraint = if self.matches(&TokenKind::Colon) {
                self.next();
                Some(self.type_annotation()?)
            } else {
                None
            };
            Ok(CasePattern {
                pattern,
                constraint,
            })
        })
    }
    fn pattern(&mut self) -> Result<Pattern, SourceError> {
        super::stack::grow(|| {
            let token = self.next();
            match token.kind {
                TokenKind::Int(value) => Ok(Pattern::Literal(Value::Int(value))),
                TokenKind::Float(value) => Ok(Pattern::Literal(Value::Float(value))),
                TokenKind::Bytes(value) => Ok(Pattern::Literal(Value::Bytes(value.into()))),
                TokenKind::Interpolated(parts) => {
                    let [StringPart::Text(value)] = parts.as_slice() else {
                        return Err(SourceError::at(
                            SourceErrorCode::InvalidPattern,
                            "interpolated strings are not match patterns",
                            token.span,
                        )
                        .with_end(token.end));
                    };
                    Ok(Pattern::Literal(Value::string(value.clone())))
                }
                TokenKind::True => Ok(Pattern::Literal(Value::Bool(true))),
                TokenKind::False => Ok(Pattern::Literal(Value::Bool(false))),
                TokenKind::Nil => Ok(Pattern::Literal(Value::Nil)),
                TokenKind::Name(name) if name == "_" => Ok(Pattern::Wildcard),
                TokenKind::Name(name) if self.matches(&TokenKind::At) => {
                    self.next();
                    self.enter_nesting(token.span.clone())?;
                    let pattern = self.pattern();
                    self.leave_nesting();
                    Ok(Pattern::At {
                        name,
                        pattern: Box::new(pattern?),
                    })
                }
                TokenKind::Name(name) if self.matches(&TokenKind::Dot) => {
                    let mut path = name;
                    while self.matches(&TokenKind::Dot) {
                        self.next();
                        let token = self.next();
                        let TokenKind::Name(part) = token.kind else {
                            return Err(SourceError::at(
                                SourceErrorCode::ExpectedSyntax,
                                "expected enum case name",
                                token.span,
                            )
                            .with_end(token.end));
                        };
                        if self.matches(&TokenKind::Dot) {
                            path.push('.');
                            path.push_str(&part);
                        } else {
                            return Ok(Pattern::EnumCase { path, case: part });
                        }
                    }
                    unreachable!()
                }
                TokenKind::Name(name) => Ok(Pattern::Binding(name)),
                TokenKind::Select => Ok(Pattern::Binding("select".into())),
                TokenKind::Caret => {
                    let token = self.next();
                    let TokenKind::Name(name) = token.kind else {
                        return Err(Self::expected_name(&token, "expected pinned binding name"));
                    };
                    Ok(Pattern::Pinned(name))
                }
                TokenKind::LBracket => self.list_pattern(&token.span),
                TokenKind::LBrace => self.map_pattern(&token.span),
                TokenKind::LExactMap => self.exact_map_pattern(&token.span),
                _ => Err(Self::expected_name(&token, "expected match pattern")),
            }
        })
    }
    /// A pattern inside a list or map pattern: a binding or wildcard there
    /// may give a type, as `c: str`.
    fn nested_pattern(&mut self) -> Result<Pattern, SourceError> {
        let pattern = self.pattern()?;
        if matches!(pattern, Pattern::Binding(_) | Pattern::Wildcard)
            && self.matches(&TokenKind::Colon)
        {
            let span = self.next().span;
            let annotation = self.type_annotation()?;
            return Ok(Pattern::Typed {
                pattern: Box::new(pattern),
                annotation: Box::new(annotation),
                span: Box::new(span),
            });
        }
        Ok(pattern)
    }
    fn rest_pattern(&mut self) -> RestPattern {
        self.next();
        if matches!(self.kind(), TokenKind::Name(_)) {
            let TokenKind::Name(name) = self.next().kind else {
                unreachable!("name token was checked");
            };
            RestPattern::Binding(name)
        } else {
            RestPattern::Discard
        }
    }
    fn list_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut items = Vec::new();
            let mut rest = None;
            if !self.matches(&TokenKind::RBracket) {
                loop {
                    if self.matches(&TokenKind::Ellipsis) {
                        rest = Some(self.rest_pattern());
                        if !self.matches(&TokenKind::RBracket) {
                            return Err(SourceError::at_token(
                                SourceErrorCode::InvalidPattern,
                                "list spread pattern must be final",
                                self.peek(),
                            ));
                        }
                        break;
                    }
                    items.push(self.nested_pattern()?);
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                    if self.matches(&TokenKind::RBracket) {
                        break;
                    }
                }
            }
            self.consume(&TokenKind::RBracket, "expected ]")?;
            self.leave_nesting();
            Ok(Pattern::List { items, rest })
        })
    }
    fn map_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::stack::grow(|| self.map_pattern_with_mode(span, false))
    }
    fn exact_map_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::stack::grow(|| self.map_pattern_with_mode(span, true))
    }
    #[allow(clippy::too_many_lines)]
    fn map_pattern_with_mode(
        &mut self,
        span: &SourceSpan,
        exact: bool,
    ) -> Result<Pattern, SourceError> {
        super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut entries = Vec::new();
            let mut rest = None;
            let closing = if exact {
                TokenKind::RExactMap
            } else {
                TokenKind::RBrace
            };
            if !self.matches(&closing) {
                if self.matches(&TokenKind::Star) {
                    if exact {
                        return Err(SourceError::at_token(
                            SourceErrorCode::InvalidPattern,
                            "exact map patterns cannot select all entries",
                            self.peek(),
                        ));
                    }
                    self.next();
                    self.consume(&closing, "expected } after *")?;
                    self.leave_nesting();
                    return Ok(Pattern::MapAll);
                }
                loop {
                    if self.matches(&TokenKind::Ellipsis) {
                        if exact {
                            return Err(SourceError::at_token(
                                SourceErrorCode::InvalidPattern,
                                "exact map patterns cannot contain a spread pattern",
                                self.peek(),
                            ));
                        }
                        rest = Some(self.rest_pattern());
                        if !self.matches(&closing) {
                            return Err(SourceError::at_token(
                                SourceErrorCode::InvalidPattern,
                                "map spread pattern must be final",
                                self.peek(),
                            ));
                        }
                        break;
                    }
                    let key = if let Some(key) = self.literal_key() {
                        if !self.matches(&TokenKind::Colon) {
                            return Err(SourceError::at_token(
                                SourceErrorCode::InvalidPattern,
                                "a literal map pattern key needs a pattern, as in `{200: value}`",
                                self.peek(),
                            ));
                        }
                        MapPatternKey::Computed(key)
                    } else if self.matches(&TokenKind::LBracket) {
                        self.next();
                        let key = self.expression()?;
                        self.consume(&TokenKind::RBracket, "expected ]")?;
                        MapPatternKey::Computed(key)
                    } else {
                        let token = self.next();
                        // A reserved key needs an explicit pattern, since the
                        // shorthand would bind the reserved word as a name.
                        if token.kind.reserved_word().is_some() && !self.matches(&TokenKind::Colon)
                        {
                            return Err(Self::expected_name(&token, "expected map pattern key"));
                        }
                        match token.kind {
                            ref kind if Self::key_name(kind).is_some() => {
                                MapPatternKey::String(Self::key_name(kind).expect("checked above"))
                            }
                            TokenKind::Interpolated(parts) => {
                                let [StringPart::Text(value)] = parts.as_slice() else {
                                    return Err(SourceError::at(
                                        SourceErrorCode::InvalidPattern,
                                        "interpolated strings are not map pattern keys",
                                        token.span,
                                    )
                                    .with_end(token.end));
                                };
                                MapPatternKey::String(value.clone())
                            }
                            _ => {
                                return Err(SourceError::at(
                                    SourceErrorCode::ExpectedSyntax,
                                    "expected map pattern key",
                                    token.span,
                                )
                                .with_end(token.end));
                            }
                        }
                    };
                    if let MapPatternKey::String(name) = &key
                    && entries.iter().any(|(existing, _)| {
                        matches!(existing, MapPatternKey::String(existing) if existing == name)
                    })
                {
                    return Err(SourceError::at_token(SourceErrorCode::DuplicateName,
                        format!("duplicate map pattern key `{name}`"),
                        self.peek(),
                    ));
                }
                    let pattern = if self.matches(&TokenKind::Colon) {
                        self.next();
                        self.nested_pattern()?
                    } else {
                        let MapPatternKey::String(name) = &key else {
                            return Err(SourceError::at_token(
                                SourceErrorCode::ExpectedSyntax,
                                "expected : after computed map pattern key",
                                self.peek(),
                            ));
                        };
                        Pattern::Binding(name.clone())
                    };
                    entries.push((key, pattern));
                    if !self.matches(&TokenKind::Comma) {
                        break;
                    }
                    self.next();
                    if self.matches(&closing) {
                        break;
                    }
                }
            }
            self.consume(&closing, if exact { "expected |}" } else { "expected }" })?;
            self.leave_nesting();
            // `{}` is the empty-map pattern; non-empty ordinary map patterns
            // remain partial unless written with the explicit exact delimiters.
            let exact = exact || entries.is_empty() && rest.is_none();
            Ok(Pattern::Map {
                entries,
                rest,
                exact,
            })
        })
    }
    fn type_annotation(&mut self) -> Result<TypeAnnotation, SourceError> {
        // Type annotations nest like expressions, and `list<list<...>>` is
        // as deep as its brackets.
        self.enter_nesting(self.peek().span.clone())?;
        let annotation = super::stack::grow(|| {
            let mut members = vec![self.type_term()?];
            while self.matches(&TokenKind::Pipe) {
                self.next();
                members.push(self.type_term()?);
            }
            Ok(if members.len() == 1 {
                members.pop().expect("type annotation has one member")
            } else {
                TypeAnnotation::Union(members)
            })
        });
        self.leave_nesting();
        annotation
    }
    /// A record type after its `{`: fields `name: Type`, named by
    /// identifiers or string literals, separated by commas or newlines.
    fn record_type(&mut self, open: &Token) -> Result<TypeAnnotation, SourceError> {
        let mut fields: Vec<(String, TypeAnnotation)> = Vec::new();
        self.separators();
        while !self.matches(&TokenKind::RBrace) {
            if self.matches(&TokenKind::End) {
                return Err(self.expected_token(&TokenKind::RBrace, "expected } in record type"));
            }
            let token = self.next();
            let name = match &token.kind {
                TokenKind::Interpolated(parts) => match parts.as_slice() {
                    [] => Some(String::new()),
                    [StringPart::Text(text)] => Some(text.clone()),
                    _ => None,
                },
                // As in a map literal, `true` and `false` are not string keys.
                TokenKind::True | TokenKind::False => None,
                kind => Self::key_name(kind),
            };
            let Some(name) = name else {
                return Err(SourceError::at(
                    SourceErrorCode::ExpectedSyntax,
                    "expected record field name",
                    token.span,
                )
                .with_end(token.end));
            };
            if fields.iter().any(|(field, _)| *field == name) {
                return Err(SourceError::at(
                    SourceErrorCode::DuplicateName,
                    format!("duplicate record field `{name}`"),
                    token.span,
                )
                .with_end(token.end));
            }
            self.consume(&TokenKind::Colon, "expected : after record field name")?;
            fields.push((name, self.type_annotation()?));
            let newline = self.is_separator();
            self.separators();
            if self.matches(&TokenKind::Comma) {
                self.next();
                self.separators();
            } else if !newline && !self.matches(&TokenKind::RBrace) {
                return Err(SourceError::at_token(
                    SourceErrorCode::ExpectedSyntax,
                    "expected comma or newline between record fields",
                    self.peek(),
                ));
            }
        }
        if fields.is_empty() {
            return Err(SourceError::at(
                SourceErrorCode::ExpectedSyntax,
                "a record type needs at least one field; use `map` or `struct` for any map or struct",
                open.span.clone(),
            )
            .with_end(self.peek().end));
        }
        self.next();
        Ok(TypeAnnotation::Record(fields))
    }
    fn type_term(&mut self) -> Result<TypeAnnotation, SourceError> {
        super::stack::grow(|| {
            let token = self.next();
            let mut annotation = match token.kind {
                TokenKind::Name(mut name) => {
                    while self.matches(&TokenKind::Dot) {
                        self.next();
                        let segment = self.next();
                        let TokenKind::Name(segment) = segment.kind else {
                            return Err(SourceError::at(
                                SourceErrorCode::ExpectedSyntax,
                                "expected type name after .",
                                segment.span,
                            ));
                        };
                        name.push('.');
                        name.push_str(&segment);
                    }
                    TypeAnnotation::Name(name)
                }
                TokenKind::Fn => TypeAnnotation::Name("fn".into()),
                TokenKind::Struct => TypeAnnotation::Name("struct".into()),
                TokenKind::LBracket => {
                    let mut elements = Vec::new();
                    if !self.matches(&TokenKind::RBracket) {
                        loop {
                            elements.push(self.type_annotation()?);
                            if !self.matches(&TokenKind::Comma) {
                                break;
                            }
                            self.next();
                        }
                    }
                    self.consume(&TokenKind::RBracket, "expected ] in tuple type")?;
                    return Ok(TypeAnnotation::Tuple(elements));
                }
                TokenKind::Nil => TypeAnnotation::Name("nil".into()),
                TokenKind::LBrace => return self.record_type(&token),
                // A whole number is the type of that one number.
                TokenKind::Int(value) => TypeAnnotation::Number(value),
                TokenKind::Minus if matches!(self.kind(), TokenKind::Int(_)) => {
                    let TokenKind::Int(value) = self.next().kind else {
                        unreachable!("an integer was checked");
                    };
                    TypeAnnotation::Number(-value)
                }
                // A string literal is the type of that one string.
                TokenKind::Interpolated(parts) => match parts.as_slice() {
                    [] => TypeAnnotation::Literal(String::new()),
                    [StringPart::Text(text)] => TypeAnnotation::Literal(text.clone()),
                    _ => {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "a string literal type cannot interpolate",
                            token.span,
                        )
                        .with_end(token.end));
                    }
                },
                _ => {
                    return Err(SourceError::at(
                        SourceErrorCode::ExpectedSyntax,
                        "expected type annotation",
                        token.span,
                    )
                    .with_end(token.end));
                }
            };
            if self.matches(&TokenKind::Less) {
                self.next();
                let mut arguments = Vec::new();
                if !self.matches(&TokenKind::Greater) {
                    loop {
                        arguments.push(self.type_annotation()?);
                        if !self.matches(&TokenKind::Comma) {
                            break;
                        }
                        self.next();
                    }
                }
                self.consume_type_close("expected > in type annotation")?;
                let TypeAnnotation::Name(name) = annotation else {
                    unreachable!("only named types have arguments")
                };
                annotation = TypeAnnotation::Apply { name, arguments };
            }
            Ok(annotation)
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
