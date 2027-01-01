//! `match` expressions and patterns: cases, their patterns and guards, and
//! list, map, and rest patterns.

use slug_vm::{PackLayout, SourceSpan, Value};

use super::super::ast::{
    BytesPart, CasePattern, Expr, ExprKind, MapPatternKey, MatchCase, Pattern, RestPattern,
    StringPart, Token, TokenKind,
};
use super::super::{SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange};
use super::Parser;

impl Parser {
    pub(super) fn match_expression(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn match_cases(
        &mut self,
        subject: Option<Box<Expr>>,
        span: SourceSpan,
    ) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn case_pattern(&mut self) -> Result<CasePattern, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn pattern(&mut self) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| {
            let token = self.next();
            match token.kind {
                TokenKind::Int(value) => Ok(Pattern::Literal(Value::Int(value))),
                TokenKind::Float(value) => Ok(Pattern::Literal(Value::Float(value))),
                TokenKind::Bytes(value) => Ok(Pattern::Literal(Value::Bytes(value.into()))),
                TokenKind::BytesTemplate(parts) => self.bytes_pattern(parts, &token.span),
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

    /// A bytes literal with fields, as a pattern: each `${pattern:type}`.
    fn bytes_pattern(
        &mut self,
        parts: Vec<BytesPart>,
        span: &SourceSpan,
    ) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| {
            self.enter_nesting(span.clone())?;
            let mut layout = PackLayout::default();
            let mut fields = Vec::new();
            let mut rest = false;
            for part in parts {
                if rest {
                    return Err(SourceError::at(
                        SourceErrorCode::InvalidPattern,
                        "a `bytes` field takes what is left, so it must be last in a pattern",
                        span.clone(),
                    ));
                }
                let tokens = match part {
                    BytesPart::Literal(bytes) => {
                        layout.literal(&bytes);
                        continue;
                    }
                    BytesPart::Field(tokens) => tokens,
                };
                let tokens = super::typed_field(&mut layout, tokens, span)?;
                let first = tokens[0].clone();
                let mut parser = Parser::new(tokens);
                parser.interpolations = self.interpolations;
                parser.nesting = self.nesting;
                parser.chain = self.chain;
                parser.separators();
                let pattern = parser.pattern()?;
                parser.separators();
                if !parser.matches(&TokenKind::End) {
                    return Err(SourceError::at_token(
                        SourceErrorCode::InvalidPattern,
                        "expected `:` and a type after the field's pattern",
                        parser.peek(),
                    ));
                }
                self.interpolations = parser.interpolations;
                let bytes = layout.ends_in_bytes_field();
                if !field_pattern(&pattern, bytes) {
                    return Err(SourceError::at_token(
                        SourceErrorCode::InvalidPattern,
                        if bytes {
                            "a `bytes` field's pattern is a name, `_`, `^name`, or a pattern of bytes"
                        } else {
                            "a number field's pattern is a name, `_`, `^name`, or a number"
                        },
                        &first,
                    ));
                }
                rest = bytes;
                fields.push(pattern);
            }
            self.leave_nesting();
            Ok(Pattern::Bytes {
                layout: layout.into_bytes(),
                fields,
            })
        })
    }

    /// A pattern inside a list or map pattern: a binding or wildcard there
    /// may give a type, as `c: str`.
    pub(super) fn nested_pattern(&mut self) -> Result<Pattern, SourceError> {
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

    pub(super) fn rest_pattern(&mut self) -> RestPattern {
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

    pub(super) fn list_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn map_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| self.map_pattern_with_mode(span, false))
    }

    pub(super) fn exact_map_pattern(&mut self, span: &SourceSpan) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| self.map_pattern_with_mode(span, true))
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn map_pattern_with_mode(
        &mut self,
        span: &SourceSpan,
        exact: bool,
    ) -> Result<Pattern, SourceError> {
        super::super::stack::grow(|| {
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

    /// An error for match cases not separated by a newline or `;`. A `,`,
    /// which other languages use, can only mean a separator here, so it is
    /// replaced; otherwise a `;` is likely what is missing.
    pub(super) fn missing_case_separator(&self) -> SourceError {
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
    pub(super) fn pattern_alternative_pipes(&self, last: Option<Token>) -> SourceError {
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
}

/// Whether `pattern` may stand in a field of a bytes pattern, which holds
/// `bytes` or else a number.
fn field_pattern(pattern: &Pattern, bytes: bool) -> bool {
    match pattern {
        Pattern::Wildcard | Pattern::Binding(_) | Pattern::Pinned(_) => true,
        Pattern::At { pattern, .. } => field_pattern(pattern, bytes),
        Pattern::Literal(value) => match value {
            Value::Int(_) | Value::Float(_) => !bytes,
            Value::Bytes(_) => bytes,
            _ => false,
        },
        Pattern::List { .. } | Pattern::Bytes { .. } => bytes,
        _ => false,
    }
}
