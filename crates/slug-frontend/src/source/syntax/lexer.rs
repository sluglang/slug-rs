/// Stateful scanner for the source front end.
use super::stack::grow;

/// The deepest `${}` inside `${}` may go. Each level holds a copy of its text
/// while the ones inside it are read, so this bounds memory, not only stack.
const MAX_INTERPOLATION_NESTING: usize = 32;
use slug_vm::SourceSpan;

use super::{
    SourceEdit, SourceError, SourceErrorCode, SourcePosition, SourceRange,
    ast::{BytesPart, StringPart, Token, TokenKind},
};

pub(super) struct Lexer {
    path: String,
    input: Vec<char>,
    index: usize,
    line: u32,
    column: u32,
    /// How many interpolations the input is inside.
    nesting: usize,
}

impl Lexer {
    fn has_valid_separators(text: &str, is_digit: impl Fn(char) -> bool) -> bool {
        let characters: Vec<_> = text.chars().collect();
        characters.iter().enumerate().all(|(index, character)| {
            *character != '_'
                || (index > 0 && is_digit(characters[index - 1]))
                    && characters
                        .get(index + 1)
                        .is_some_and(|next| is_digit(*next))
        })
    }

    fn current_line_is_blank(&self) -> bool {
        self.input[..self.index]
            .iter()
            .rev()
            .take_while(|value| **value != '\n')
            .all(|value| matches!(value, ' ' | '\t' | '\r'))
    }

    fn documentation(&mut self, span: SourceSpan) -> Result<String, SourceError> {
        let mut content = String::new();
        loop {
            let value = self.next().ok_or_else(|| {
                SourceError::at(
                    SourceErrorCode::UnterminatedLiteral,
                    "unterminated documentation block",
                    span.clone(),
                )
                .with_end(self.position())
            })?;
            if value == '*' && self.peek() == Some('/') {
                self.next();
                break;
            }
            content.push(value);
        }
        // A block on one line needs no `*` of its own.
        if content.contains('\n')
            && content
                .lines()
                .any(|line| !line.trim().is_empty() && !line.trim_start().starts_with('*'))
        {
            return Err(SourceError::at(
                SourceErrorCode::InvalidDocumentation,
                "every non-empty documentation line must begin with *",
                span,
            )
            .with_end(self.position()));
        }
        Ok(content)
    }

    fn string(
        &mut self,
        delimiter: char,
        raw: bool,
        span: &SourceSpan,
    ) -> Result<Vec<StringPart>, SourceError> {
        self.next();
        let triple =
            self.peek() == Some(delimiter) && self.input.get(self.index + 1) == Some(&delimiter);
        if triple {
            self.next();
            self.next();
        }
        let mut parts = Vec::new();
        let mut text = String::new();
        loop {
            if self.peek() == Some(delimiter)
                && (!triple
                    || (self.input.get(self.index + 1) == Some(&delimiter)
                        && self.input.get(self.index + 2) == Some(&delimiter)))
            {
                self.next();
                if triple {
                    self.next();
                    self.next();
                }
                break;
            }
            let value = self.next().ok_or_else(|| {
                SourceError::at(
                    SourceErrorCode::UnterminatedLiteral,
                    "unterminated string",
                    span.clone(),
                )
                .with_end(self.position())
            })?;
            if !raw && value == '$' && self.peek() == Some('{') {
                if !text.is_empty() {
                    parts.push(StringPart::Text(std::mem::take(&mut text)));
                }
                parts.push(StringPart::Expr(self.interpolation(span)?));
            } else if !raw
                && value == '$'
                && self
                    .peek()
                    .is_some_and(|value| value == '_' || value.is_alphabetic())
            {
                if !text.is_empty() {
                    parts.push(StringPart::Text(std::mem::take(&mut text)));
                }
                let mut name = String::new();
                while self
                    .peek()
                    .is_some_and(|value| value == '_' || value.is_alphanumeric())
                {
                    name.push(self.next().expect("peeked character exists"));
                }
                parts.push(StringPart::Name(name));
            } else if !raw && value == '\\' {
                self.escape(&mut text, span)?;
            } else {
                text.push(value);
            }
        }
        if triple {
            if text.starts_with('\n') {
                text.remove(0);
            }
            if text.ends_with('\n') {
                text.pop();
            }
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(StringPart::Text(text));
        }
        Ok(parts)
    }

    /// A bytes literal, the `0x"` already read: its bytes, or, with
    /// `${expression:type}` fields among them, a template.
    fn bytes_literal(&mut self, span: &SourceSpan) -> Result<TokenKind, SourceError> {
        let mut parts = Vec::new();
        let mut digits = String::new();
        loop {
            match self.next() {
                Some('"') => break,
                Some(value) if value.is_ascii_hexdigit() => digits.push(value),
                Some('$') if self.peek() == Some('{') => {
                    if !digits.is_empty() {
                        parts.push(BytesPart::Literal(self.hex_pairs(&digits, span)?));
                        digits.clear();
                    }
                    parts.push(BytesPart::Field(self.interpolation(span)?));
                }
                Some('$') => {
                    return Err(SourceError::at(
                        SourceErrorCode::InvalidByteLiteral,
                        "a field in a byte literal is written `${value:type}`, such as `${x:u8}`",
                        span.clone(),
                    )
                    .with_end(self.position()));
                }
                Some(_) => {
                    return Err(SourceError::at(
                        SourceErrorCode::InvalidByteLiteral,
                        "invalid hexadecimal digit in byte literal",
                        span.clone(),
                    )
                    .with_end(self.position()));
                }
                None => {
                    return Err(SourceError::at(
                        SourceErrorCode::UnterminatedLiteral,
                        "unterminated byte literal",
                        span.clone(),
                    )
                    .with_end(self.position()));
                }
            }
        }
        let rest = self.hex_pairs(&digits, span)?;
        if parts.is_empty() {
            return Ok(TokenKind::Bytes(rest));
        }
        if !rest.is_empty() {
            parts.push(BytesPart::Literal(rest));
        }
        Ok(TokenKind::BytesTemplate(parts))
    }

    /// The bytes a run of hexadecimal `digits` writes.
    fn hex_pairs(&self, digits: &str, span: &SourceSpan) -> Result<Vec<u8>, SourceError> {
        let invalid = |message: &str| {
            SourceError::at(SourceErrorCode::InvalidByteLiteral, message, span.clone())
                .with_end(self.position())
        };
        if !digits.len().is_multiple_of(2) {
            return Err(invalid(
                "byte literal must contain complete hexadecimal byte pairs",
            ));
        }
        (0..digits.len())
            .step_by(2)
            .map(|index| u8::from_str_radix(&digits[index..index + 2], 16))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| invalid("invalid byte literal"))
    }

    /// The escape after a backslash in a double-quoted string, added to
    /// `text`.
    fn escape(&mut self, text: &mut String, span: &SourceSpan) -> Result<(), SourceError> {
        match self.next() {
            Some('n') => text.push('\n'),
            Some('r') => text.push('\r'),
            Some('t') => text.push('\t'),
            Some('b') => text.push('\u{8}'),
            Some('f') => text.push('\u{c}'),
            Some('"') => text.push('"'),
            Some('\\') => text.push('\\'),
            Some('$') => text.push('$'),
            Some(first @ '0'..='7') => {
                let mut digits = String::from(first);
                for _ in 0..2 {
                    if let Some(value @ '0'..='7') = self.peek() {
                        digits.push(value);
                        self.next();
                    } else {
                        break;
                    }
                }
                let value = u32::from_str_radix(&digits, 8)
                    .expect("one to three octal digits always parse");
                text.push(char::from_u32(value).expect("three octal digits fit in char"));
            }
            Some(value) => {
                text.push('\\');
                text.push(value);
            }
            None => {
                return Err(SourceError::at(
                    SourceErrorCode::UnterminatedLiteral,
                    "unterminated string",
                    span.clone(),
                )
                .with_end(self.position()));
            }
        }
        Ok(())
    }

    /// The tokens of a `${...}` in a string, the `$` already read and `{`
    /// next, which it reads through the matching `}`: braces and strings
    /// inside nest, strings with interpolations of their own included.
    fn interpolation(&mut self, string: &SourceSpan) -> Result<Vec<Token>, SourceError> {
        self.next();
        let (line, column) = (self.line, self.column);
        let start = self.index;
        self.skip_interpolation(string, self.nesting + 1)?;
        // The closing brace is not the expression's.
        let source: String = self.input[start..self.index - 1].iter().collect();
        if source.trim().is_empty() {
            return Err(SourceError::at(
                SourceErrorCode::ExpectedSyntax,
                "expected an expression inside `${}`",
                SourceSpan::new(self.path.clone(), line, column),
            ));
        }
        let inner = Self {
            path: self.path.clone(),
            input: source.chars().collect(),
            index: 0,
            line,
            column,
            nesting: self.nesting + 1,
        };
        grow(|| inner.tokens())
    }

    /// Reads past the `}` that closes a `${`, whose `{` has been read.
    /// `level` counts the interpolations it is inside, itself included: each
    /// is a level of recursion here, so they are bounded here.
    fn skip_interpolation(&mut self, string: &SourceSpan, level: usize) -> Result<(), SourceError> {
        if level > MAX_INTERPOLATION_NESTING {
            return Err(SourceError::at(
                SourceErrorCode::NestingLimitExceeded,
                format!("`${{}}` in strings nests more than {MAX_INTERPOLATION_NESTING} deep"),
                string.clone(),
            ));
        }
        let mut depth = 1usize;
        loop {
            let Some(value) = self.next() else {
                return Err(SourceError::at(
                    SourceErrorCode::UnterminatedLiteral,
                    "unterminated `${` in string",
                    string.clone(),
                )
                .with_end(self.position()));
            };
            match value {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(());
                    }
                }
                '"' | '\'' => grow(|| self.skip_string(value, string, level))?,
                _ => {}
            }
        }
    }

    /// Reads past a string inside an interpolation, its opening quote read:
    /// its escapes and its own interpolations are skipped whole.
    fn skip_string(
        &mut self,
        delimiter: char,
        string: &SourceSpan,
        level: usize,
    ) -> Result<(), SourceError> {
        let raw = delimiter == '\'';
        let triple =
            self.peek() == Some(delimiter) && self.input.get(self.index + 1) == Some(&delimiter);
        if triple {
            self.next();
            self.next();
        }
        loop {
            let Some(value) = self.next() else {
                return Err(SourceError::at(
                    SourceErrorCode::UnterminatedLiteral,
                    "unterminated string",
                    string.clone(),
                )
                .with_end(self.position()));
            };
            if value == delimiter
                && (!triple
                    || (self.peek() == Some(delimiter)
                        && self.input.get(self.index + 1) == Some(&delimiter)))
            {
                if triple {
                    self.next();
                    self.next();
                }
                return Ok(());
            }
            if !raw && value == '\\' {
                self.next();
            } else if !raw && value == '$' && self.peek() == Some('{') {
                self.next();
                grow(|| self.skip_interpolation(string, level + 1))?;
            }
        }
    }

    pub(super) fn new(path: &str, input: &str) -> Self {
        Self {
            path: path.into(),
            input: input.chars().collect(),
            index: 0,
            line: 1,
            column: 1,
            nesting: 0,
        }
    }

    /// A decimal integer literal too large for a 64-bit integer. Written
    /// with a fraction it is a float instead: a fix when the float holds the
    /// same value, and otherwise a suggestion, since the float rounds it.
    fn integer_out_of_range(&self, digits: &str, span: SourceSpan) -> SourceError {
        let end = self.position();
        let error = SourceError::at(
            SourceErrorCode::InvalidNumber,
            "integer literal is out of range; the largest is 9223372036854775807",
            span,
        )
        .with_end(end);
        let edit = SourceEdit {
            range: SourceRange { start: end, end },
            text: ".0".into(),
        };
        let float: f64 = digits.parse().expect("decimal digits parse as a float");
        let rounded = format!("{float:.0}");
        if rounded == digits.trim_start_matches('0') {
            error.with_fix("write it as a float, which holds it exactly", edit)
        } else {
            error.with_suggestion(
                format!("write it as a float, which rounds it to {rounded}"),
                edit,
            )
        }
    }

    fn position(&self) -> SourcePosition {
        SourcePosition {
            line: self.line,
            column: self.column,
        }
    }

    fn span(&self) -> SourceSpan {
        SourceSpan::new(self.path.clone(), self.line, self.column)
    }

    fn peek(&self) -> Option<char> {
        self.input.get(self.index).copied()
    }

    fn next(&mut self) -> Option<char> {
        let value = self.peek()?;
        self.index += 1;
        if value == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(value)
    }
}

impl Lexer {
    /// Whether a newline after `tokens` continues the expression. A `>` that
    /// closes a type's arguments, as at the end of `type T = list<num>`, does
    /// not, though a comparison's `>` does.
    fn newline_continues(&self, tokens: &[Token], closes_type: bool) -> bool {
        (!closes_type
            && matches!(
                tokens.last().map(|token| &token.kind),
                Some(
                    TokenKind::Eq
                        | TokenKind::EqEq
                        | TokenKind::BangEq
                        | TokenKind::Less
                        | TokenKind::LessEq
                        | TokenKind::Greater
                        | TokenKind::GreaterEq
                        | TokenKind::AndAnd
                        | TokenKind::OrOr
                        | TokenKind::QuestionQuestion
                        | TokenKind::Ampersand
                        | TokenKind::Pipe
                        | TokenKind::ShiftLeft
                        | TokenKind::ShiftRight
                        | TokenKind::Plus
                        | TokenKind::PlusColon
                        | TokenKind::Minus
                        | TokenKind::Star
                        | TokenKind::Slash
                        | TokenKind::Percent
                        | TokenKind::Colon
                        | TokenKind::ColonPlus
                        | TokenKind::At
                        | TokenKind::Caret
                        | TokenKind::Dot
                )
            ))
            || self.next_starts_infix()
    }
    /// Where the code of the line at `self.index` begins, past any lines that
    /// hold only comments. A blank line is not passed: it ends the statement.
    /// Nor is a documentation comment, which belongs to what follows it.
    fn next_code(&self) -> usize {
        let blanks = |mut index: usize| {
            while matches!(self.input.get(index), Some(' ' | '\t' | '\r')) {
                index += 1;
            }
            index
        };
        let mut index = blanks(self.index);
        loop {
            let ahead = |offset: usize| self.input.get(index + offset).copied();
            let end = match (ahead(0), ahead(1), ahead(2)) {
                (Some('#'), ..) | (Some('/'), Some('/'), _) => {
                    let rest = &self.input[index..];
                    index + rest.iter().take_while(|&&value| value != '\n').count()
                }
                (Some('/'), Some('*'), third) if third != Some('*') => {
                    let body = &self.input[index + 2..];
                    let Some(close) = body.windows(2).position(|pair| pair == ['*', '/']) else {
                        return index;
                    };
                    index + 2 + close + 2
                }
                _ => return index,
            };
            index = blanks(end);
            if self.input.get(index) == Some(&'\n') {
                index = blanks(index + 1);
            }
        }
    }
    fn next_starts_infix(&self) -> bool {
        let index = self.next_code();
        if self.pinned_match_case_starts_at(index) {
            return false;
        }
        // A line beginning with `??` continues; one beginning with the `???`
        // placeholder is a statement of its own.
        let coalesce = matches!(
            (self.input.get(index), self.input.get(index + 1), self.input.get(index + 2)),
            (Some('?'), Some('?'), next) if next != Some(&'?')
        );
        // `-` and `!` are also prefix operators. A line beginning with `-`
        // continues only when a space follows it, so `-k` starts a statement
        // and `- k` subtracts; one beginning with `!` continues only as `!=`.
        match self.input.get(index) {
            Some('-') => {
                return matches!(
                    self.input.get(index + 1),
                    None | Some(' ' | '\t' | '\r' | '\n')
                );
            }
            Some('!') => return self.input.get(index + 1) == Some(&'='),
            _ => {}
        }
        // A documentation comment is the one comment `next_code` stops at.
        coalesce
            || !matches!(
                (self.input.get(index), self.input.get(index + 1)),
                (Some('/'), Some('*'))
            ) && matches!(
                self.input.get(index),
                Some(
                    '+' | '-'
                        | '*'
                        | '/'
                        | '%'
                        | ':'
                        | '<'
                        | '>'
                        | '='
                        | '!'
                        | '&'
                        | '|'
                        | '^'
                        | '.',
                )
            )
    }

    fn pinned_match_case_starts_at(&self, mut index: usize) -> bool {
        if self.input.get(index) != Some(&'^') {
            return false;
        }
        index += 1;
        if !self
            .input
            .get(index)
            .is_some_and(|value| *value == '_' || value.is_alphabetic())
        {
            return false;
        }
        while self
            .input
            .get(index)
            .is_some_and(|value| *value == '_' || value.is_alphanumeric())
        {
            index += 1;
        }
        while matches!(self.input.get(index), Some(' ' | '\t' | '\r')) {
            index += 1;
        }
        matches!(
            (self.input.get(index), self.input.get(index + 1)),
            (Some('='), Some('>'))
        )
    }
    /// Pushes a token that ends at the current position.
    fn push(&self, tokens: &mut Vec<Token>, kind: TokenKind, span: SourceSpan) {
        tokens.push(Token {
            kind,
            span,
            end: self.position(),
        });
    }
    #[allow(clippy::too_many_lines)]
    pub(super) fn tokens(mut self) -> Result<Vec<Token>, SourceError> {
        let mut result = Vec::new();
        // The open delimiters, innermost last: `true` for a brace. A newline
        // separates statements at top level and directly inside braces, but
        // continues a parenthesized or bracketed expression, even one inside
        // a block, while a block inside parentheses still separates its own
        // statements.
        let mut open: Vec<bool> = Vec::new();
        // The `<`s still open after a type constructor such as `list` or
        // `chan`, and the token count just after the last `>` that closed
        // one, so a line ending in a type is not read as a comparison.
        let mut type_angles = 0usize;
        let mut type_closed_at = None;
        while let Some(character) = self.peek() {
            let span = self.span();
            match character {
                ' ' | '\t' | '\r' => {
                    self.next();
                }
                ';' => {
                    self.next();
                    self.push(&mut result, TokenKind::Semicolon, span);
                }
                '\n' => {
                    let blank = self.current_line_is_blank();
                    self.next();
                    let closes_type = type_closed_at == Some(result.len());
                    if open.last().is_none_or(|brace| *brace)
                        && !self.newline_continues(&result, closes_type)
                    {
                        type_angles = 0;
                        self.push(
                            &mut result,
                            if blank {
                                TokenKind::BlankSep
                            } else {
                                TokenKind::Sep
                            },
                            span,
                        );
                    }
                }
                '#' => {
                    self.next();
                    while self.peek().is_some_and(|value| value != '\n') {
                        self.next();
                    }
                }
                '+' => {
                    self.next();
                    let kind = if self.peek() == Some(':') {
                        self.next();
                        TokenKind::PlusColon
                    } else {
                        TokenKind::Plus
                    };
                    self.push(&mut result, kind, span);
                }
                '-' => {
                    self.next();
                    self.push(&mut result, TokenKind::Minus, span);
                }
                '*' => {
                    self.next();
                    self.push(&mut result, TokenKind::Star, span);
                }
                '%' => {
                    self.next();
                    self.push(&mut result, TokenKind::Percent, span);
                }
                '/' => {
                    self.next();
                    match self.peek() {
                        Some('/') => {
                            self.next();
                            while self.peek().is_some_and(|value| value != '\n') {
                                self.next();
                            }
                        }
                        Some('*') => {
                            self.next();
                            if self.peek() == Some('*') {
                                self.next();
                                let documentation = self.documentation(span.clone())?;
                                self.push(
                                    &mut result,
                                    TokenKind::Documentation(documentation),
                                    span,
                                );
                            } else {
                                let mut closed = false;
                                while let Some(value) = self.next() {
                                    if value == '*' && self.peek() == Some('/') {
                                        self.next();
                                        closed = true;
                                        break;
                                    }
                                }
                                if !closed {
                                    return Err(SourceError::at(
                                        SourceErrorCode::UnterminatedLiteral,
                                        "unterminated block comment",
                                        span,
                                    )
                                    .with_end(self.position()));
                                }
                            }
                        }
                        Some('>') => {
                            self.next();
                            self.push(&mut result, TokenKind::Pipeline, span);
                        }
                        _ => self.push(&mut result, TokenKind::Slash, span),
                    }
                }
                '&' => {
                    self.next();
                    let kind = if self.peek() == Some('&') {
                        self.next();
                        TokenKind::AndAnd
                    } else {
                        TokenKind::Ampersand
                    };
                    self.push(&mut result, kind, span);
                }
                '|' => {
                    self.next();
                    let kind = if self.peek() == Some('|') {
                        self.next();
                        TokenKind::OrOr
                    } else if self.peek() == Some('}') {
                        self.next();
                        open.pop();
                        TokenKind::RExactMap
                    } else {
                        TokenKind::Pipe
                    };
                    self.push(&mut result, kind, span);
                }
                '(' => {
                    self.next();
                    open.push(false);
                    self.push(&mut result, TokenKind::LParen, span);
                }
                ')' => {
                    self.next();
                    open.pop();
                    self.push(&mut result, TokenKind::RParen, span);
                }
                '{' => {
                    self.next();
                    open.push(true);
                    let kind = if self.peek() == Some('|') {
                        self.next();
                        TokenKind::LExactMap
                    } else {
                        TokenKind::LBrace
                    };
                    self.push(&mut result, kind, span);
                }
                '}' => {
                    self.next();
                    open.pop();
                    self.push(&mut result, TokenKind::RBrace, span);
                }
                '[' => {
                    self.next();
                    open.push(false);
                    self.push(&mut result, TokenKind::LBracket, span);
                }
                ']' => {
                    self.next();
                    open.pop();
                    self.push(&mut result, TokenKind::RBracket, span);
                }
                ',' => {
                    self.next();
                    self.push(&mut result, TokenKind::Comma, span);
                }
                ':' => {
                    self.next();
                    let kind = if self.peek() == Some('+') {
                        self.next();
                        TokenKind::ColonPlus
                    } else {
                        TokenKind::Colon
                    };
                    self.push(&mut result, kind, span);
                }
                '@' => {
                    self.next();
                    self.push(&mut result, TokenKind::At, span);
                }
                '?' => {
                    self.next();
                    if self.peek() == Some('?') && self.input.get(self.index + 1) == Some(&'?') {
                        self.next();
                        self.next();
                        self.push(&mut result, TokenKind::NotImplemented, span);
                    } else if self.peek() == Some('?') {
                        self.next();
                        self.push(&mut result, TokenKind::QuestionQuestion, span);
                    } else {
                        return Err(SourceError::at(
                            SourceErrorCode::ExpectedSyntax,
                            "expected ?? or ???",
                            span,
                        )
                        .with_end(self.position()));
                    }
                }
                '^' => {
                    self.next();
                    self.push(&mut result, TokenKind::Caret, span);
                }
                '~' => {
                    self.next();
                    self.push(&mut result, TokenKind::Tilde, span);
                }
                '.' => {
                    self.next();
                    let kind = if self.peek() == Some('.') {
                        self.next();
                        if self.peek() != Some('.') {
                            return Err(SourceError::at(
                                SourceErrorCode::ExpectedSyntax,
                                "expected . after ..",
                                span,
                            )
                            .with_end(self.position()));
                        }
                        self.next();
                        TokenKind::Ellipsis
                    } else {
                        TokenKind::Dot
                    };
                    self.push(&mut result, kind, span);
                }
                '=' => {
                    self.next();
                    let kind = if self.peek() == Some('=') {
                        self.next();
                        TokenKind::EqEq
                    } else if self.peek() == Some('>') {
                        self.next();
                        TokenKind::Arrow
                    } else {
                        TokenKind::Eq
                    };
                    self.push(&mut result, kind, span);
                }
                '!' => {
                    self.next();
                    let kind = if self.peek() == Some('=') {
                        self.next();
                        TokenKind::BangEq
                    } else {
                        TokenKind::Bang
                    };
                    self.push(&mut result, kind, span);
                }
                '<' => {
                    self.next();
                    let kind = if self.peek() == Some('=') {
                        self.next();
                        TokenKind::LessEq
                    } else if self.peek() == Some('<') {
                        self.next();
                        TokenKind::ShiftLeft
                    } else {
                        if opens_type_arguments(&result, type_angles) {
                            type_angles += 1;
                        }
                        TokenKind::Less
                    };
                    self.push(&mut result, kind, span);
                }
                '>' => {
                    self.next();
                    let kind = if self.peek() == Some('=') {
                        self.next();
                        TokenKind::GreaterEq
                    } else if self.peek() == Some('>') {
                        self.next();
                        TokenKind::ShiftRight
                    } else {
                        TokenKind::Greater
                    };
                    let closing = match kind {
                        TokenKind::Greater => 1,
                        TokenKind::ShiftRight => 2,
                        _ => 0,
                    };
                    let closes = closing > 0 && type_angles >= closing;
                    if closes {
                        type_angles -= closing;
                    }
                    self.push(&mut result, kind, span);
                    if closes {
                        type_closed_at = Some(result.len());
                    }
                }
                '0'..='9' => {
                    let mut text = String::new();
                    while self
                        .peek()
                        .is_some_and(|value| value.is_ascii_digit() || value == '_')
                    {
                        text.push(self.next().expect("peeked character exists"));
                    }
                    if !Self::has_valid_separators(&text, |value| value.is_ascii_digit()) {
                        return Err(SourceError::at(
                            SourceErrorCode::InvalidNumber,
                            "invalid number separator",
                            span,
                        )
                        .with_end(self.position()));
                    }
                    if text == "0" && self.peek() == Some('x') {
                        self.next();
                        if self.peek() == Some('"') {
                            self.next();
                            let kind = self.bytes_literal(&span)?;
                            self.push(&mut result, kind, span);
                            continue;
                        }

                        if self.peek() == Some('_') {
                            self.next();
                            if !self.peek().is_some_and(|value| value.is_ascii_hexdigit()) {
                                return Err(SourceError::at(
                                    SourceErrorCode::InvalidNumber,
                                    "expected hexadecimal digit",
                                    span,
                                )
                                .with_end(self.position()));
                            }
                        }
                        let mut digits = String::new();
                        while self
                            .peek()
                            .is_some_and(|value| value.is_ascii_hexdigit() || value == '_')
                        {
                            let value = self.next().expect("peeked character exists");
                            digits.push(value);
                        }
                        if digits.is_empty() {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "expected hexadecimal digit",
                                span,
                            )
                            .with_end(self.position()));
                        }
                        if !Self::has_valid_separators(&digits, |value| value.is_ascii_hexdigit()) {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "invalid hexadecimal number separator",
                                span,
                            )
                            .with_end(self.position()));
                        }
                        digits.retain(|value| value != '_');
                        let value = i64::from_str_radix(&digits, 16).map_err(|_| {
                            SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "invalid hexadecimal number",
                                span.clone(),
                            )
                            .with_end(self.position())
                        })?;
                        self.push(&mut result, TokenKind::Int(value), span);
                        continue;
                    }

                    let mut float = false;
                    if self.peek() == Some('.')
                        && self
                            .input
                            .get(self.index + 1)
                            .is_some_and(char::is_ascii_digit)
                    {
                        float = true;
                        text.push(self.next().expect("decimal point exists"));
                        while self
                            .peek()
                            .is_some_and(|value| value.is_ascii_digit() || value == '_')
                        {
                            text.push(self.next().expect("peeked character exists"));
                        }
                        let fraction = text.rsplit_once('.').map_or("", |(_, fraction)| fraction);
                        if !Self::has_valid_separators(fraction, |value| value.is_ascii_digit()) {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "invalid number separator",
                                span,
                            )
                            .with_end(self.position()));
                        }
                    }
                    if matches!(self.peek(), Some('e' | 'E')) {
                        float = true;
                        text.push(self.next().expect("exponent marker exists"));
                        if matches!(self.peek(), Some('+' | '-')) {
                            text.push(self.next().expect("exponent sign exists"));
                        }
                        if !self.peek().is_some_and(|value| value.is_ascii_digit()) {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "expected exponent digit",
                                span,
                            )
                            .with_end(self.position()));
                        }
                        while self.peek().is_some_and(|value| value.is_ascii_digit()) {
                            text.push(self.next().expect("peeked character exists"));
                        }
                    }
                    let text = text.replace('_', "");
                    if float {
                        let value: f64 = text.parse().map_err(|_| {
                            SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "invalid number",
                                span.clone(),
                            )
                            .with_end(self.position())
                        })?;
                        if !value.is_finite() {
                            return Err(SourceError::at(
                                SourceErrorCode::InvalidNumber,
                                "non-finite number",
                                span,
                            )
                            .with_end(self.position()));
                        }
                        self.push(&mut result, TokenKind::Float(value), span);
                    } else {
                        let Ok(value) = text.parse() else {
                            return Err(self.integer_out_of_range(&text, span));
                        };
                        self.push(&mut result, TokenKind::Int(value), span);
                    }
                }
                '"' => {
                    let kind = TokenKind::Interpolated(self.string('"', false, &span)?);
                    self.push(&mut result, kind, span);
                }
                '\'' => {
                    let kind = TokenKind::Interpolated(self.string('\'', true, &span)?);
                    self.push(&mut result, kind, span);
                }
                value if value == '_' || value.is_alphabetic() => {
                    let mut text = String::new();
                    while self
                        .peek()
                        .is_some_and(|item| item == '_' || item.is_alphanumeric())
                    {
                        text.push(self.next().expect("peeked character exists"));
                    }
                    let kind = match text.as_str() {
                        "val" => TokenKind::Val,
                        "export" => TokenKind::Export,
                        "foreign" => TokenKind::Foreign,
                        "resource" => TokenKind::Resource,
                        "enum" => TokenKind::Enum,
                        "var" => TokenKind::Var,
                        "fn" => TokenKind::Fn,
                        "if" => TokenKind::If,
                        "else" => TokenKind::Else,
                        "return" => TokenKind::Return,
                        "throw" => TokenKind::Throw,
                        "defer" => TokenKind::Defer,
                        "onsuccess" => TokenKind::Onsuccess,
                        "onerror" => TokenKind::Onerror,
                        "recur" => TokenKind::Recur,
                        "nursery" => TokenKind::Nursery,
                        "spawn" => TokenKind::Spawn,
                        "fork" => TokenKind::Fork,
                        "select" => TokenKind::Select,
                        "as" => TokenKind::As,
                        "match" => TokenKind::Match,
                        "true" => TokenKind::True,
                        "false" => TokenKind::False,
                        "nil" => TokenKind::Nil,
                        _ => TokenKind::Name(text),
                    };
                    self.push(&mut result, kind, span);
                }
                _ => {
                    return Err(SourceError::at(
                        SourceErrorCode::UnexpectedCharacter,
                        format!("unexpected character `{character}`"),
                        span,
                    )
                    .with_end(self.position()));
                }
            }
        }
        self.push(&mut result, TokenKind::End, self.span());
        Ok(result)
    }
}

/// Whether a `<` after `tokens` opens type arguments, so that the `>` that
/// closes them may end a line: after `fn`, `struct`, or a built-in generic
/// type, inside type arguments already, or after a name that begins or
/// continues an annotation (after its `:`) or a type declaration (`type
/// Name<T> = Other<T>`), as a generic alias is written.
fn opens_type_arguments(tokens: &[Token], type_angles: usize) -> bool {
    match tokens.last().map(|token| &token.kind) {
        Some(TokenKind::Fn) => true,
        Some(TokenKind::Name(name)) => {
            matches!(
                name.as_str(),
                "list" | "map" | "task" | "sink" | "source" | "chan"
            ) || type_angles > 0
                || in_type_position(&tokens[..tokens.len() - 1])
        }
        _ => false,
    }
}

/// Whether the tokens before a name place it in a type: back over the
/// tokens a type is written with, to the `:` of an annotation, or to a
/// `type` declaration or the `=` of one.
fn in_type_position(tokens: &[Token]) -> bool {
    let mut after_equals = false;
    for token in tokens.iter().rev().take(64) {
        match &token.kind {
            TokenKind::Name(name) if name == "type" => return true,
            TokenKind::Colon => return !after_equals,
            TokenKind::Eq if !after_equals => after_equals = true,
            TokenKind::Name(_)
            | TokenKind::Dot
            | TokenKind::Pipe
            | TokenKind::Less
            | TokenKind::Greater
            | TokenKind::ShiftRight
            | TokenKind::Comma
            | TokenKind::LBracket
            | TokenKind::RBracket
            | TokenKind::Fn
            | TokenKind::Nil => {}
            _ => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{Lexer, TokenKind};

    fn separators(source: &str) -> usize {
        Lexer::new("test.slug", source)
            .tokens()
            .expect("lex")
            .iter()
            .filter(|token| matches!(token.kind, TokenKind::Sep | TokenKind::BlankSep))
            .count()
    }

    #[test]
    fn comment_lines_do_not_end_a_continued_expression() {
        for comment in [
            "// two",
            "# two",
            "/* two */",
            "/* two\n   lines */",
            "// two\n    // three",
        ] {
            for operator in ["+", "/>", "&&", "??", "- "] {
                let source = format!("a\n    {comment}\n    {operator} b");
                assert_eq!(separators(&source), 0, "{source}");
            }
            // What follows a comment may still be a statement of its own.
            for line in ["b", "-b", "???"] {
                let source = format!("a\n    {comment}\n    {line}");
                assert!(separators(&source) > 0, "{source}");
            }
        }
        // A block comment may share its line with the operator.
        assert_eq!(separators("a\n    /* two */ + b"), 0);
        // A blank line still ends the statement.
        assert!(separators("a\n    // two\n\n    + b") > 0);
    }
}
