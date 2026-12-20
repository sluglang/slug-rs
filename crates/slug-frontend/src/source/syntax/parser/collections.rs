//! Lists, maps, blocks that open like maps, and structs: schemas,
//! constructions, and copies.

use slug_vm::{SourceSpan, Value};
use std::fmt::Write as _;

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

    /// `struct {...}` is removed: a fixed set of fields is a closed record
    /// type. Always an error, with a fix where the struct is a `val`'s whole
    /// value and its fields are annotated or have a literal default.
    pub(super) fn struct_schema(&mut self, span: SourceSpan) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
            let keyword = self.index - 1;
            let generic = self.matches(&TokenKind::Less);
            if generic {
                self.alias_type_parameters()?;
            }
            let fields = self.schema_fields()?;
            let error = SourceError::at(
                SourceErrorCode::RemovedSyntax,
                "`struct` is removed; a fixed set of fields is a closed record type, `type Name = {| field: type |}`",
                span,
            )
            .with_end(self.previous_end());
            match (!generic)
                .then(|| self.struct_fix(keyword, &fields))
                .flatten()
            {
                Some(edits) => Err(error.with_fix_edits(
                    "declare a closed record type, and write each construction as a map literal",
                    edits,
                )),
                None => Err(error),
            }
        })
    }

    /// The edits that make `val Name = struct {...}`, the tokens from
    /// `keyword` (the `struct`) to the one before the cursor, a
    /// `type Name = {| ... |}`, and each `Name {...}` construction in the
    /// source a map literal that gives the fields it leaves out their literal
    /// defaults. `None` when a field's type cannot be written, or a default
    /// cannot be copied to a construction that leaves it out.
    #[allow(clippy::too_many_lines)]
    fn struct_fix(&self, keyword: usize, fields: &[StructSchemaField]) -> Option<Vec<SourceEdit>> {
        let tokens = &self.tokens;
        let (TokenKind::Val, TokenKind::Name(name), TokenKind::Eq) = (
            &tokens.get(keyword.checked_sub(3)?)?.kind,
            &tokens.get(keyword.checked_sub(2)?)?.kind,
            &tokens.get(keyword.checked_sub(1)?)?.kind,
        ) else {
            return None;
        };
        let at = |token: &Token| SourcePosition {
            line: token.span.line,
            column: token.span.column,
        };
        let replace = |start: SourcePosition, end: SourcePosition, text: String| SourceEdit {
            range: SourceRange { start, end },
            text,
        };
        // Each field's type, and its default as source text where it is one.
        let mut members = Vec::new();
        for field in fields {
            let default = field.default.as_ref().map(literal_text);
            let written = match (&field.annotation, &default) {
                (Some(annotation), _) => annotation.text(),
                (None, Some(Some((_, kind)))) => (*kind).into(),
                _ => return None,
            };
            members.push((
                field.name.clone(),
                written,
                default.map(|default| default.map(|(text, _)| text)),
            ));
        }
        let declaration = tokens.get(keyword - 3)?;
        let mut edits = vec![
            replace(at(declaration), declaration.end, "type".into()),
            replace(
                at(&tokens[keyword]),
                self.previous_end(),
                format!(
                    "{{| {} |}}",
                    members
                        .iter()
                        .map(|(field, written, _)| format!("{field}: {written}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            ),
        ];
        let mut index = 0;
        while index + 1 < tokens.len() {
            let constructs = matches!(&tokens[index].kind, TokenKind::Name(candidate) if candidate == name)
                && index != keyword - 2
                && !matches!(
                    index.checked_sub(1).map(|before| &tokens[before].kind),
                    Some(TokenKind::Dot)
                )
                && matches!(tokens[index + 1].kind, TokenKind::LBrace);
            index += 1;
            if !constructs {
                continue;
            }
            let (opening, name_token) = (index, &tokens[index - 1]);
            // The keys of the fields written, at the braces' own depth.
            let mut present = Vec::new();
            let mut depth = 0usize;
            let mut closing = None;
            for (offset, token) in tokens[opening..].iter().enumerate() {
                match token.kind {
                    TokenKind::LBrace
                    | TokenKind::LExactMap
                    | TokenKind::LBracket
                    | TokenKind::LParen => depth += 1,
                    TokenKind::RBrace
                    | TokenKind::RExactMap
                    | TokenKind::RBracket
                    | TokenKind::RParen => {
                        depth -= 1;
                        if depth == 0 {
                            closing = Some(opening + offset);
                            break;
                        }
                    }
                    TokenKind::Name(ref key)
                        if depth == 1
                            && matches!(tokens[opening + offset + 1].kind, TokenKind::Colon)
                            && matches!(
                                tokens[opening + offset - 1].kind,
                                TokenKind::LBrace
                                    | TokenKind::Comma
                                    | TokenKind::Sep
                                    | TokenKind::BlankSep
                            ) =>
                    {
                        present.push(key.clone());
                    }
                    _ => {}
                }
            }
            let closing = closing?;
            // A brace that is not a construction of this struct's fields.
            if !present
                .iter()
                .all(|key| members.iter().any(|(field, ..)| field == key))
            {
                continue;
            }
            if present.is_empty() && !matches!(tokens[opening + 1].kind, TokenKind::RBrace) {
                continue;
            }
            let mut added = String::new();
            for (field, _, default) in &members {
                if present.contains(field) {
                    continue;
                }
                if let Some(default) = default {
                    let text = default.clone()?;
                    if !present.is_empty() || !added.is_empty() {
                        added.push_str(", ");
                    }
                    let _ = write!(added, "{field}: {text}");
                }
            }
            edits.push(replace(at(name_token), at(&tokens[opening]), String::new()));
            if !added.is_empty() {
                let added = added.strip_prefix(", ").unwrap_or(&added).to_owned();
                if present.is_empty() {
                    let end = at(&tokens[closing]);
                    edits.push(replace(end, end, added));
                } else {
                    // After the last value, so a space before the brace stays.
                    let end = tokens[closing - 1].end;
                    edits.push(replace(end, end, format!(", {added}")));
                }
            }
        }
        Some(edits)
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

/// A literal default as source text and its type, or `None` for any other
/// expression.
fn literal_text(default: &Expr) -> Option<(String, &'static str)> {
    use slug_vm::Value;
    match &default.kind {
        ExprKind::Value(Value::Int(value)) => Some((value.to_string(), "num")),
        ExprKind::Value(Value::Float(value)) => Some((value.to_string(), "num")),
        ExprKind::Value(Value::Bool(value)) => Some((value.to_string(), "bool")),
        ExprKind::Value(Value::Nil) => Some(("nil".into(), "any|nil")),
        ExprKind::Value(Value::Str(text)) => Some((format!("{:?}", &**text), "str")),
        _ => None,
    }
}
