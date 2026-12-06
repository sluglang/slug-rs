//! Statements and declarations: `val`, `var`, functions' and types'
//! declarations, `foreign` declarations, documentation comments, and tags.

use slug_vm::{DeferMode, SourceSpan};

use super::super::ast::{Expr, ExprKind, Parameter, Tag, TokenKind};
use super::super::{SourceError, SourceErrorCode};
use super::Parser;

pub(super) enum DocumentationPrefix {
    Declaration(String),
    Module { content: String, span: SourceSpan },
    None,
}

impl Parser {
    #[allow(clippy::too_many_lines)]
    pub(super) fn statement(&mut self) -> Result<Expr, SourceError> {
        let expression = super::super::stack::grow(|| {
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
    pub(super) fn alias_type_parameters(&mut self) -> Result<Vec<String>, SourceError> {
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
    pub(super) fn foreign_declaration(
        &mut self,
        exported: bool,
        documentation: Option<String>,
        tags: Vec<Tag>,
    ) -> Result<Expr, SourceError> {
        super::super::stack::grow(|| {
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
                    signature: Box::new(super::super::ast::ForeignSignature {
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

    pub(super) fn documentation_prefix(&mut self) -> Result<DocumentationPrefix, SourceError> {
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

    pub(super) fn tag(&mut self) -> Result<Tag, SourceError> {
        super::super::stack::grow(|| {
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
}
