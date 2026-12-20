//! Type annotations: names, applications, unions, tuples, records, and
//! literals.

use super::super::ast::{StringPart, Token, TokenKind, TypeAnnotation};
use super::super::{SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange};
use super::Parser;

impl Parser {
    pub(super) fn type_annotation(&mut self) -> Result<TypeAnnotation, SourceError> {
        // Type annotations nest like expressions, and `list<list<...>>` is
        // as deep as its brackets.
        self.enter_nesting(self.peek().span.clone())?;
        let annotation = super::super::stack::grow(|| {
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

    /// A record type after its `{`, or after its `{|` when `closed`: fields
    /// `name: Type`, named by identifiers or string literals, separated by
    /// commas or newlines.
    pub(super) fn record_type(
        &mut self,
        open: &Token,
        closed: bool,
    ) -> Result<TypeAnnotation, SourceError> {
        let (end, end_text) = if closed {
            (TokenKind::RExactMap, "expected |} in closed record type")
        } else {
            (TokenKind::RBrace, "expected } in record type")
        };
        let mut fields: Vec<(String, TypeAnnotation)> = Vec::new();
        self.separators();
        while !self.matches(&end) {
            if self.matches(&TokenKind::End) {
                return Err(self.expected_token(&end, end_text));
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
            } else if !newline && !self.matches(&end) {
                // The wrong closing delimiter is that, not a missing comma.
                if self.matches(&TokenKind::RBrace) || self.matches(&TokenKind::RExactMap) {
                    return Err(self.expected_token(&end, end_text));
                }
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
        Ok(TypeAnnotation::Record { fields, closed })
    }

    pub(super) fn type_term(&mut self) -> Result<TypeAnnotation, SourceError> {
        super::super::stack::grow(|| {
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
                TokenKind::Fn => return self.function_type(&token),
                // A group, as `(fn(num):num)|nil`, which a function type's
                // result, taking the rest of a union, would not leave.
                TokenKind::LParen => {
                    let inner = self.type_annotation()?;
                    self.consume(&TokenKind::RParen, "expected ) after the type")?;
                    return Ok(inner);
                }
                TokenKind::Struct => return self.removed_struct_type(&token),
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
                TokenKind::LBrace => return self.record_type(&token, false),
                TokenKind::LExactMap => return self.record_type(&token, true),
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

    /// A function type after its `fn`: `fn(params):result`, or a bare `fn`
    /// with neither. It is held as `fn` applied to the result, then the
    /// parameters.
    fn function_type(&mut self, keyword: &Token) -> Result<TypeAnnotation, SourceError> {
        if self.matches(&TokenKind::Less) {
            return if self.type_arguments_precede_paren() {
                self.polymorphic_function_type(keyword)
            } else {
                self.removed_function_type(keyword)
            };
        }
        if !self.matches(&TokenKind::LParen) {
            return Ok(TypeAnnotation::Name("fn".into()));
        }
        let (parameters, result) = self.function_signature()?;
        let mut arguments = parameters;
        arguments.insert(0, result);
        Ok(TypeAnnotation::Apply {
            name: "fn".into(),
            arguments,
        })
    }

    /// A function type's `(params):result`, from its `(`.
    fn function_signature(&mut self) -> Result<(Vec<TypeAnnotation>, TypeAnnotation), SourceError> {
        self.next();
        let mut parameters = Vec::new();
        if !self.matches(&TokenKind::RParen) {
            loop {
                parameters.push(self.type_annotation()?);
                if !self.matches(&TokenKind::Comma) {
                    break;
                }
                self.next();
            }
        }
        self.consume(&TokenKind::RParen, "expected ) in function type")?;
        if !self.matches(&TokenKind::Colon) {
            return Err(SourceError::at_token(
                SourceErrorCode::ExpectedSyntax,
                "a function type gives its result: write `:type` after the parameters, as \
                 `fn(num):num`, or `:nil` for a function that gives nothing back",
                self.peek(),
            ));
        }
        self.next();
        let result = self.type_annotation()?;
        Ok((parameters, result))
    }

    /// A function type with type parameters of its own, `fn<T>(list<T>):T`,
    /// from its `<`. The names are checked where types are resolved.
    fn polymorphic_function_type(
        &mut self,
        keyword: &Token,
    ) -> Result<TypeAnnotation, SourceError> {
        self.next();
        let mut names = Vec::new();
        loop {
            let token = self.next();
            let TokenKind::Name(name) = token.kind else {
                return Err(SourceError::at(
                    SourceErrorCode::ExpectedSyntax,
                    "expected a type parameter name in a function type",
                    token.span,
                )
                .with_end(token.end));
            };
            let bound = if self.matches(&TokenKind::Colon) {
                self.next();
                Some(self.type_annotation()?)
            } else {
                None
            };
            names.push((name, bound));
            if !self.matches(&TokenKind::Comma) {
                break;
            }
            self.next();
        }
        self.consume_type_close("expected > after a function type's type parameters")?;
        if !self.matches(&TokenKind::LParen) {
            return Err(SourceError::at(
                SourceErrorCode::ExpectedSyntax,
                "a function type with type parameters gives its parameters and result: \
                 `fn<T>(list<T>):T`",
                keyword.span.clone(),
            ));
        }
        let (parameters, result) = self.function_signature()?;
        Ok(TypeAnnotation::Poly {
            names,
            parameters,
            result: Box::new(result),
        })
    }

    /// The error for `struct<S>`, which `S` replaced, with the edit that
    /// writes it: a declared struct becomes a closed record type of its name.
    /// A bare `struct` has no replacement to offer.
    fn removed_struct_type(&mut self, keyword: &Token) -> Result<TypeAnnotation, SourceError> {
        let error = |end| {
            SourceError::at(
                SourceErrorCode::RemovedSyntax,
                "`struct` is removed: write the closed record type itself, `S` for `struct<S>`, or a record type `{| field: type |}`",
                keyword.span.clone(),
            )
            .with_end(end)
        };
        if !self.matches(&TokenKind::Less) {
            return Err(error(keyword.end));
        }
        self.next();
        let inner = self.type_annotation()?;
        let close = self.consume_type_close("expected > in type annotation")?;
        Err(error(close.end).with_fix_edits(
            "write the type the struct's name now is",
            vec![SourceEdit {
                range: SourceRange {
                    start: SourcePosition {
                        line: keyword.span.line,
                        column: keyword.span.column,
                    },
                    end: close.end,
                },
                text: inner.text(),
            }],
        ))
    }

    /// The error for `fn<result, params>`, the spelling a function type had
    /// before `fn(params):result`, with the edit that writes it.
    fn removed_function_type(&mut self, keyword: &Token) -> Result<TypeAnnotation, SourceError> {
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
        let close = self.consume_type_close("expected > in type annotation")?;
        let old = format!(
            "fn<{}>",
            arguments
                .iter()
                .map(TypeAnnotation::text)
                .collect::<Vec<_>>()
                .join(", ")
        );
        let error = |message: String| {
            SourceError::at(
                SourceErrorCode::RemovedSyntax,
                message,
                keyword.span.clone(),
            )
            .with_end(close.end)
        };
        if arguments.is_empty() {
            return Err(error(
                "`fn<>` is removed: a function type is written `fn(params):result`".into(),
            ));
        }
        let new = TypeAnnotation::Apply {
            name: "fn".into(),
            arguments,
        }
        .text();
        let start = SourcePosition {
            line: keyword.span.line,
            column: keyword.span.column,
        };
        Err(error(format!("`{old}` is written `{new}` now")).with_fix(
            format!("write `{new}`"),
            SourceEdit {
                range: SourceRange {
                    start,
                    end: close.end,
                },
                text: new,
            },
        ))
    }

    /// Whether the `<...>` that begins at the next token is followed by a
    /// `(`, which makes what is inside type parameters, not types.
    fn type_arguments_precede_paren(&self) -> bool {
        let mut depth = 0usize;
        let mut index = self.index;
        while let Some(token) = self.tokens.get(index) {
            match token.kind {
                TokenKind::Less => depth += 1,
                TokenKind::Greater => depth = depth.saturating_sub(1),
                // `>>` closes two: with only ours open, it closes an
                // enclosing type's too, which the next token follows.
                TokenKind::ShiftRight if depth < 2 => return false,
                TokenKind::ShiftRight => depth -= 2,
                TokenKind::End => return false,
                _ => {}
            }
            index += 1;
            if depth == 0 {
                return self
                    .tokens
                    .get(index)
                    .is_some_and(|next| matches!(next.kind, TokenKind::LParen));
            }
        }
        false
    }

    /// Consumes the `>` closing a type's arguments. The lexer reads `>>` as
    /// one shift token, so in `list<list<str>>` it is split: the first `>`
    /// closes the inner type and the second remains for the outer one.
    pub(super) fn consume_type_close(&mut self, message: &str) -> Result<Token, SourceError> {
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
}
