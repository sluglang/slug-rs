//! Lists, maps, blocks that open like maps, and structs: schemas,
//! constructions, and copies.

use slug_vm::{SourceSpan, Value};

use super::super::ast::{Expr, ExprKind, ListElement, StructSchemaField, Token, TokenKind};
use super::super::{SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange};
use super::{Parser, STRUCT_FIELD_SEPARATOR};

impl Parser {
    pub(super) fn starts_struct_init(&self) -> bool {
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

    pub(super) fn struct_schema(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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
    pub(super) fn schema_fields(&mut self) -> Result<Vec<StructSchemaField>, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn struct_init(
        &mut self,
        schema: Expr,
        span: SourceSpan,
    ) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
            let opening = self.index - 1;
            let fields = self.struct_fields(&span)?;
            if matches!(&schema.kind, ExprKind::Name(name) if name == "Error") {
                return Err(self.error_construction(&schema, opening));
            }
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

    /// An error for `Error {...}`, which `Error(...)` replaced, with a fix
    /// that rewrites it: the braces become parentheses and each field's `:`
    /// an `=`, so every argument is named. `opening` is the index of the
    /// `{`; the parser has consumed through the matching `}`.
    fn error_construction(&self, schema: &Expr, opening: usize) -> SourceError {
        let tokens = &self.tokens[opening..self.index];
        let at = |token: &Token| SourcePosition {
            line: token.span.line,
            column: token.span.column,
        };
        let replace = |token: &Token, text: &str| SourceEdit {
            range: SourceRange {
                start: at(token),
                end: token.end,
            },
            text: text.into(),
        };
        let mut edits = vec![SourceEdit {
            range: SourceRange {
                start: schema.end,
                end: at(&tokens[0]),
            },
            text: String::new(),
        }];
        let mut depth = 0usize;
        for token in tokens {
            match token.kind {
                TokenKind::LBrace
                | TokenKind::LParen
                | TokenKind::LBracket
                | TokenKind::LExactMap => {
                    if depth == 0 {
                        edits.push(replace(token, "("));
                    }
                    depth += 1;
                }
                TokenKind::RBrace
                | TokenKind::RParen
                | TokenKind::RBracket
                | TokenKind::RExactMap => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        edits.push(replace(token, ")"));
                    }
                }
                TokenKind::Colon if depth == 1 => edits.push(replace(token, " =")),
                _ => {}
            }
        }
        SourceError::at(
            SourceErrorCode::RemovedSyntax,
            "`Error {...}` is removed; `Error(msg = ..., type = ...)` builds the standard error",
            schema.span.clone(),
        )
        .with_end(self.previous_end())
        .with_fix_edits(
            "write `Error(...)` with each field as a named argument",
            edits,
        )
    }

    /// An error for `copy` written before the value it copies, as in other
    /// languages' prefix forms. When `copy value { fields }` follows, the
    /// value parses as a struct construction, and moving `copy` after it is
    /// the one reading, so that is offered as a fix.
    pub(super) fn prefix_copy(&mut self, copy: &Token) -> SourceError {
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

    pub(super) fn struct_copy(
        &mut self,
        value: Expr,
        span: SourceSpan,
    ) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn struct_fields(
        &mut self,
        span: &SourceSpan,
    ) -> Result<Vec<(String, Expr)>, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn list(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn map_or_block(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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

    pub(super) fn next_non_separator_index(&self) -> usize {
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

    pub(super) fn starts_computed_map_key(&self, index: usize) -> bool {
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

    pub(super) fn map(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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
}
