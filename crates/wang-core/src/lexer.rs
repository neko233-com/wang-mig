use std::sync::Arc;

use crate::{ast::FloatLiteral, source::{Diagnostic, SourceFile, Span}};

pub(crate) const UNEXPECTED_CHARACTER_CODE: &str = "E_LEX_CHARACTER";

#[derive(Clone, Debug, PartialEq)]
pub enum TokenKind {
    Ident(String),
    Int(i64),
    WideInt(u64),
    Float(FloatLiteral),
    Str(Vec<StrPart>),
    /// `b"..."` byte literal; payload is the decoded UTF-8 text whose bytes
    /// form the buffer (no interpolation).
    BytesLit(String),
    Fn,
    Struct,
    Class,
    Enum,
    Interface,
    Implements,
    Wang,
    Async,
    Await,
    Import,
    As,
    Pub,
    Readonly,
    Extern,
    Let,
    Var,
    Hot,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Return,
    True,
    False,
    New,
    At,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Dot,
    DotDot,
    Arrow,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Eq,
    EqEq,
    Bang,
    BangEq,
    Question,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AmpAmp,
    PipePipe,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    Eof,
}

impl TokenKind {
    pub fn describe(&self) -> String {
        match self {
            TokenKind::Ident(s) => format!("identifier `{}`", s),
            TokenKind::Int(v) => format!("integer `{}`", v),
            TokenKind::WideInt(v) => format!("integer `{}`", v),
            TokenKind::Float(v) => format!("float `{}`", v.binary64()),
            TokenKind::Str(_) => "string literal".to_string(),
            TokenKind::BytesLit(_) => "byte literal".to_string(),
            TokenKind::Eof => "end of file".to_string(),
            other => format!("`{}`", other.symbol()),
        }
    }

    fn symbol(&self) -> &'static str {
        match self {
            TokenKind::Fn => "fn",
            TokenKind::Struct => "struct",
            TokenKind::Class => "class",
            TokenKind::Enum => "enum",
            TokenKind::Interface => "interface",
            TokenKind::Implements => "implements",
            TokenKind::Wang => "wang",
            TokenKind::Async => "async",
            TokenKind::Await => "await",
            TokenKind::Import => "import",
            TokenKind::As => "as",
            TokenKind::Pub => "pub",
            TokenKind::Readonly => "readonly",
            TokenKind::Extern => "extern",
            TokenKind::Let => "let",
            TokenKind::Var => "var",
            TokenKind::Hot => "hot",
            TokenKind::If => "if",
            TokenKind::Else => "else",
            TokenKind::While => "while",
            TokenKind::For => "for",
            TokenKind::In => "in",
            TokenKind::Break => "break",
            TokenKind::Continue => "continue",
            TokenKind::Return => "return",
            TokenKind::True => "true",
            TokenKind::False => "false",
            TokenKind::New => "new",
            TokenKind::At => "@",
            TokenKind::LParen => "(",
            TokenKind::RParen => ")",
            TokenKind::LBrace => "{",
            TokenKind::RBrace => "}",
            TokenKind::LBracket => "[",
            TokenKind::RBracket => "]",
            TokenKind::Comma => ",",
            TokenKind::Colon => ":",
            TokenKind::Semi => ";",
            TokenKind::Dot => ".",
            TokenKind::DotDot => "..",
            TokenKind::Arrow => "->",
            TokenKind::Plus => "+",
            TokenKind::Minus => "-",
            TokenKind::Star => "*",
            TokenKind::Slash => "/",
            TokenKind::Percent => "%",
            TokenKind::Eq => "=",
            TokenKind::EqEq => "==",
            TokenKind::Bang => "!",
            TokenKind::BangEq => "!=",
            TokenKind::Question => "?",
            TokenKind::Lt => "<",
            TokenKind::LtEq => "<=",
            TokenKind::Gt => ">",
            TokenKind::GtEq => ">=",
            TokenKind::AmpAmp => "&&",
            TokenKind::PipePipe => "||",
            TokenKind::PlusEq => "+=",
            TokenKind::MinusEq => "-=",
            TokenKind::StarEq => "*=",
            TokenKind::SlashEq => "/=",
            TokenKind::PercentEq => "%=",
            TokenKind::Ident(_) | TokenKind::Int(_) | TokenKind::WideInt(_) | TokenKind::Float(_) | TokenKind::Str(_) | TokenKind::BytesLit(_) => "",
            TokenKind::Eof => "",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StrPart {
    Text(String),
    Expr(String, Span),
}

#[derive(Clone, Debug)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

pub fn lex(file: Arc<SourceFile>) -> (Vec<Token>, Vec<Diagnostic>) {
    let len = file.text.len();
    let start = file.code_start();
    let mut lexer = Lexer::new(file, start, len);
    lexer.run();
    (lexer.tokens, lexer.diagnostics)
}

/// Lex a slice of a source file, keeping absolute spans. Used for string
/// interpolation expressions.
pub fn lex_range(file: Arc<SourceFile>, start: usize, end: usize) -> (Vec<Token>, Vec<Diagnostic>) {
    if file.text.get(start..end).is_none() {
        // A diagnostic span is itself consumed by UTF-8 line/column lookup.
        let offset = file.text.floor_char_boundary(start.min(file.text.len()));
        let span = Span::new(offset, offset);
        return (
            vec![Token { kind: TokenKind::Eof, span }],
            vec![Diagnostic::error_code(
                Some(file), span, "E_LEX_RANGE",
                format!("invalid UTF-8 source range {start}..{end}"),
            )],
        );
    }
    let mut lexer = Lexer::new(file, start, end);
    lexer.run();
    (lexer.tokens, lexer.diagnostics)
}

struct Lexer {
    file: Arc<SourceFile>,
    /// Byte offset of the lexed range inside the file.
    base: usize,
    pos: usize,
    end: usize,
    tokens: Vec<Token>,
    diagnostics: Vec<Diagnostic>,
}

impl Lexer {
    fn new(file: Arc<SourceFile>, start: usize, end: usize) -> Self {
        let start = start.min(file.text.len());
        let end = end.min(file.text.len());
        Self {
            file,
            base: start,
            pos: 0,
            end: end.saturating_sub(start),
            tokens: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    fn slice(&self, start: usize, end: usize) -> &str {
        &self.file.text[self.base + start..self.base + end]
    }

    fn tail(&self, start: usize) -> &str {
        &self.file.text[self.base + start..self.base + self.end]
    }

    fn abs(&self, pos: usize) -> usize {
        self.base + pos
    }

    fn span(&self, start: usize) -> Span {
        Span::new(self.abs(start), self.abs(self.pos))
    }

    fn error(&mut self, span: Span, message: impl Into<String>) {
        self.diagnostics
            .push(Diagnostic::error(Some(self.file.clone()), span, message));
    }

    fn peek(&self) -> Option<char> {
        self.tail(self.pos).chars().next()
    }

    fn peek_byte(&self) -> Option<u8> {
        self.tail(self.pos).as_bytes().first().copied()
    }

    fn peek_next_byte(&self) -> Option<u8> {
        self.tail(self.pos).as_bytes().get(1).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn push(&mut self, kind: TokenKind, start: usize) {
        self.tokens.push(Token {
            kind,
            span: self.span(start),
        });
    }

    fn run(&mut self) {
        while self.pos < self.end {
            let start = self.pos;
            let ch = match self.peek() {
                Some(c) => c,
                None => break,
            };
            if ch.is_whitespace() {
                self.bump();
                continue;
            }
            if ch == '/' {
                match self.peek_next_byte() {
                    Some(b'/') => {
                        self.skip_line_comment();
                        continue;
                    }
                    Some(b'*') => {
                        if !self.skip_block_comment() {
                            self.error(self.span(start), "unterminated block comment");
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if ch.is_ascii_digit() {
                self.lex_number(start);
                continue;
            }
            if ch == '"' {
                self.lex_string(start);
                continue;
            }
            if ch == '_' || ch.is_alphabetic() {
                self.lex_ident(start);
                continue;
            }
            self.lex_symbol(start);
        }
        let span = Span::new(self.abs(self.pos), self.abs(self.pos));
        self.tokens.push(Token {
            kind: TokenKind::Eof,
            span,
        });
    }

    fn lex_ident(&mut self, start: usize) {
        // Raw strings: r"..." / r#"..."# never interpolate and never process
        // escapes, which keeps JSON, YAML and shader snippets readable.
        let rest = self.tail(self.pos);
        if rest.starts_with("b\"") {
            self.bump();
            self.lex_bytes_string(start);
            return;
        }
        if let Some(hashes) = Self::raw_hashes(rest) {
            for _ in 0..=hashes {
                self.bump();
            }
            self.lex_raw_string(start, hashes);
            return;
        }
        self.skip_ident();
        let text = self.slice(start, self.pos);
        let kind = match text {
            "fn" => TokenKind::Fn,
            "struct" => TokenKind::Struct,
            "class" => TokenKind::Class,
            "enum" => TokenKind::Enum,
            "interface" => TokenKind::Interface,
            "implements" => TokenKind::Implements,
            "wang" => TokenKind::Wang,
            "async" => TokenKind::Async,
            "await" => TokenKind::Await,
            "import" => TokenKind::Import,
            "as" => TokenKind::As,
            "pub" => TokenKind::Pub,
            "readonly" => TokenKind::Readonly,
            "extern" => TokenKind::Extern,
            "let" => TokenKind::Let,
            // Kotlin-style alias: `val` is an immutable binding, identical to `let`.
            "val" => TokenKind::Let,
            "var" => TokenKind::Var,
            "hot" => TokenKind::Hot,
            "if" => TokenKind::If,
            "else" => TokenKind::Else,
            "while" => TokenKind::While,
            "for" => TokenKind::For,
            "in" => TokenKind::In,
            "break" => TokenKind::Break,
            "continue" => TokenKind::Continue,
            "return" => TokenKind::Return,
            "true" => TokenKind::True,
            "false" => TokenKind::False,
            "new" => TokenKind::New,
            _ => TokenKind::Ident(text.to_string()),
        };
        self.push(kind, start);
    }

    // Find the number spelling without emitting a token or diagnostic.
    // Normal lexing and interpolation boundary scanning use the same bytes.
    fn scan_number(&mut self) -> (usize, u32, bool) {
        let start = self.pos;
        if self.peek() == Some('0') {
            let radix = match self.peek_next_byte() {
                Some(b'x' | b'X') => Some(16),
                Some(b'b' | b'B') => Some(2),
                _ => None,
            };
            if let Some(radix) = radix {
                self.bump();
                self.bump();
                let digits_start = self.pos;
                while self.peek().is_some_and(|c| {
                    c == '_'
                        || (radix == 16 && c.is_ascii_hexdigit())
                        || (radix == 2 && matches!(c, '0' | '1'))
                }) {
                    self.bump();
                }
                return (digits_start, radix, false);
            }
        }
        let mut is_float = false;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '_') {
            self.bump();
        }
        // A single `.` followed by a digit starts a fractional part. `..` is
        // the range operator and must not be consumed here.
        if self.peek() == Some('.') && self.peek_next_byte() != Some(b'.') {
            if let Some(next) = self.tail(self.pos + 1).chars().next() {
                if next.is_ascii_digit() {
                    is_float = true;
                    self.bump();
                    while let Some(c) = self.peek() {
                        if c.is_ascii_digit() || c == '_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                }
            }
        }
        // Exponent.
        if matches!(self.peek(), Some('e') | Some('E')) {
            let exponent = self.tail(self.pos + 1).as_bytes();
            let offset = usize::from(matches!(exponent.first(), Some(b'+') | Some(b'-')));
            if exponent.get(offset).is_some_and(u8::is_ascii_digit) {
                is_float = true;
                self.bump();
                if matches!(self.peek(), Some('+') | Some('-')) {
                    self.bump();
                }
                while let Some(c) = self.peek() {
                    if c.is_ascii_digit() || c == '_' {
                        self.bump();
                    } else {
                        break;
                    }
                }
            }
        }
        (start, 10, is_float)
    }

    fn lex_number(&mut self, start: usize) {
        let (digits_start, radix, is_float) = self.scan_number();
        let raw: String = self
            .slice(digits_start, self.pos)
            .chars()
            .filter(|c| *c != '_')
            .collect();
        if raw.is_empty() {
            self.error(self.span(start), match radix {
                16 => "hex literal needs at least one digit",
                2 => "binary literal needs at least one digit",
                _ => unreachable!("a decimal starts with one digit"),
            });
            self.push(TokenKind::Int(0), start);
            return;
        }
        if is_float {
            let literal = match raw.parse::<f64>() {
                Ok(wide) if wide.is_finite() => match raw.parse::<f32>() {
                    // A finite binary64 source may become infinity at the
                    // checked binary32 width, as before. Never first round
                    // this decimal to the binary64 carrier.
                    Ok(narrow) => FloatLiteral::new(wide, narrow),
                    Err(_) => {
                        self.error(self.span(start), "invalid float literal");
                        FloatLiteral::new(0.0, 0.0)
                    }
                },
                Ok(_) => {
                    self.diagnostics.push(Diagnostic::error_code(
                        Some(self.file.clone()), self.span(start), "E_FLOAT_RANGE",
                        "float literal exceeds the finite float64 range",
                    ));
                    FloatLiteral::new(0.0, 0.0)
                }
                Err(_) => {
                    self.error(self.span(start), "invalid float literal");
                    FloatLiteral::new(0.0, 0.0)
                }
            };
            self.push(TokenKind::Float(literal), start);
        } else {
            self.integer_magnitude(&raw, radix, start);
        }
    }

    fn integer_magnitude(&mut self, raw: &str, radix: u32, start: usize) {
        match u64::from_str_radix(raw, radix) {
            Ok(magnitude) => match i64::try_from(magnitude) {
                Ok(signed) => self.push(TokenKind::Int(signed), start),
                Err(_) => self.push(TokenKind::WideInt(magnitude), start),
            },
            Err(_) => {
                self.diagnostics.push(Diagnostic::error_code(
                    Some(self.file.clone()), self.span(start), "E_INT_LITERAL_RANGE",
                    "integer literal is too large for uint64",
                ));
                self.push(TokenKind::Int(0), start);
            }
        }
    }

    fn lex_raw_string(&mut self, start: usize, hashes: usize) {
        self.bump(); // opening quote
        let text_start = self.pos;
        let (text_end, closed) = self.skip_raw_body(hashes);
        if !closed {
            self.error(self.span(start), "unterminated raw string literal");
        }
        let text = self.slice(text_start, text_end).to_string();
        self.push(TokenKind::Str(vec![StrPart::Text(text)]), start);
    }

    fn raw_hashes(tail: &str) -> Option<usize> {
        let tail = tail.strip_prefix('r')?;
        let hashes = tail.bytes().take_while(|&b| b == b'#').count();
        (tail.as_bytes().get(hashes) == Some(&b'"')).then_some(hashes)
    }

    // The opening quote has already been consumed. Return the text end,
    // excluding the closing delimiter when present.
    fn skip_raw_body(&mut self, hashes: usize) -> (usize, bool) {
        while let Some(c) = self.peek() {
            let at = self.pos;
            self.bump();
            if c == '"' {
                let tail = self.tail(self.pos).as_bytes();
                if tail.get(..hashes).is_some_and(|prefix| prefix.iter().all(|&b| b == b'#')) {
                    self.pos += hashes;
                    return (at, true);
                }
            }
        }
        (self.pos, false)
    }

    fn skip_ident(&mut self) {
        while self.peek().is_some_and(|c| c == '_' || c.is_alphanumeric()) {
            self.bump();
        }
    }

    fn skip_hex_digits(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_hexdigit()) {
            self.bump();
        }
    }

    fn skip_line_comment(&mut self) {
        while self.peek().is_some_and(|c| c != '\n') {
            self.bump();
        }
    }

    fn skip_block_comment(&mut self) -> bool {
        self.bump(); // /
        self.bump(); // *
        let mut depth = 1usize;
        while let Some(c) = self.bump() {
            match (c, self.peek_byte()) {
                ('/', Some(b'*')) => {
                    self.bump();
                    depth += 1;
                }
                ('*', Some(b'/')) => {
                    self.bump();
                    depth -= 1;
                    if depth == 0 {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    // This is only a range finder. The ranged lexer/parser still provide
    // token validation, expression diagnostics and expression-depth checks.
    fn interpolation_end(&mut self) -> Option<usize> {
        enum Frame {
            Expr(usize),
            String { interpolated: bool },
        }
        let mut frames = vec![Frame::Expr(0)];
        while let Some(c) = self.peek() {
            match frames.last_mut()? {
                Frame::Expr(depth) => match (c, self.peek_next_byte()) {
                    ('}', _) if *depth == 0 => {
                        frames.pop();
                        if frames.is_empty() {
                            return Some(self.pos);
                        }
                        self.bump();
                    }
                    ('}', _) => {
                        *depth -= 1;
                        self.bump();
                    }
                    ('{', _) => {
                        *depth += 1;
                        self.bump();
                    }
                    ('/', Some(b'/')) => self.skip_line_comment(),
                    ('/', Some(b'*')) => {
                        if !self.skip_block_comment() {
                            return None;
                        }
                    }
                    ('"', _) | ('b', Some(b'"')) => {
                        if c == 'b' {
                            self.bump();
                        }
                        self.bump();
                        frames.push(Frame::String { interpolated: c != 'b' });
                    }
                    ('r', _) => {
                        if let Some(hashes) = Self::raw_hashes(self.tail(self.pos)) {
                            for _ in 0..hashes + 2 {
                                self.bump();
                            }
                            if !self.skip_raw_body(hashes).1 {
                                return None;
                            }
                        } else {
                            self.skip_ident();
                        }
                    }
                    (c, _) if c.is_ascii_digit() => { self.scan_number(); }
                    (c, _) if c == '_' || c.is_alphabetic() => self.skip_ident(),
                    _ => { self.bump(); }
                },
                Frame::String { interpolated } => {
                    self.bump();
                    match c {
                        '\\' => {
                            // Match lex_escape's consumed range even if a
                            // malformed Unicode escape leaves a quote next.
                            if self.bump() == Some('u') && self.peek() == Some('{') {
                                self.bump();
                                self.skip_hex_digits();
                                if self.peek() == Some('}') {
                                    self.bump();
                                }
                            }
                        }
                        '"' => { frames.pop(); }
                        '{' if *interpolated => frames.push(Frame::Expr(0)),
                        _ => {}
                    }
                }
            }
        }
        None
    }

    /// Called on the backslash in either literal mode. Only a trailing
    /// backslash ends recovery; a missing delimiter leaves the next scalar
    /// for the enclosing scanner. All ranges stay relative until span().
    fn lex_escape(&mut self, text: &mut String) -> bool {
        let start = self.pos;
        self.bump();
        let Some(esc) = self.bump() else {
            self.error(self.span(start), "unterminated escape sequence");
            return false;
        };
        match esc {
            'n' => text.push('\n'),
            't' => text.push('\t'),
            'r' => text.push('\r'),
            '0' => text.push('\0'),
            '\\' | '"' | '{' | '}' => text.push(esc),
            'u' => {
                if self.peek() != Some('{') {
                    self.error(self.span(start), "expected `{` after \\u");
                    return true;
                }
                self.bump();
                let hex_start = self.pos;
                self.skip_hex_digits();
                if self.peek() != Some('}') {
                    self.error(self.span(start), "expected `}` after unicode escape");
                    return true;
                }
                let scalar = u32::from_str_radix(self.slice(hex_start, self.pos), 16)
                    .ok()
                    .and_then(char::from_u32);
                self.bump();
                match scalar {
                    Some(c) => text.push(c),
                    None => self.error(self.span(start), "invalid unicode escape"),
                }
            }
            other => {
                self.error(self.span(start), format!("unknown escape sequence `\\{}`", other));
                text.push(other);
            }
        }
        true
    }

    fn lex_string(&mut self, start: usize) {
        self.bump(); // opening quote
        let mut parts: Vec<StrPart> = Vec::new();
        let mut text = String::new();
        loop {
            let Some(ch) = self.peek() else {
                self.error(
                    Span::new(self.abs(start), self.abs(self.pos)),
                    "unterminated string literal",
                );
                break;
            };
            match ch {
                '"' => {
                    self.bump();
                    break;
                }
                '\\' => {
                    if !self.lex_escape(&mut text) {
                        break;
                    }
                }
                '{' => {
                    if !text.is_empty() {
                        parts.push(StrPart::Text(std::mem::take(&mut text)));
                    }
                    self.bump();
                    let expr_start = self.pos;
                    if let Some(expr_end) = self.interpolation_end() {
                        let raw = self.slice(expr_start, expr_end).trim().to_string();
                        let span = Span::new(self.abs(expr_start), self.abs(expr_end));
                        if raw.is_empty() {
                            self.error(span, "empty interpolation expression");
                        } else {
                            parts.push(StrPart::Expr(raw, span));
                        }
                        self.bump();
                    } else {
                        self.error(
                            Span::new(self.abs(start), self.abs(self.pos)),
                            "unterminated interpolation expression",
                        );
                    }
                }
                _ => {
                    text.push(ch);
                    self.bump();
                }
            }
        }
        if !text.is_empty() || parts.is_empty() {
            parts.push(StrPart::Text(text));
        }
        self.push(TokenKind::Str(parts), start);
    }

    fn lex_bytes_string(&mut self, start: usize) {
        self.bump(); // opening quote
        let mut text = String::new();
        loop {
            let Some(ch) = self.peek() else {
                self.error(
                    Span::new(self.abs(start), self.abs(self.pos)),
                    "unterminated byte literal",
                );
                break;
            };
            match ch {
                '"' => {
                    self.bump();
                    break;
                }
                '\\' => {
                    if !self.lex_escape(&mut text) {
                        break;
                    }
                }
                _ => {
                    text.push(ch);
                    self.bump();
                }
            }
        }
        self.push(TokenKind::BytesLit(text), start);
    }

    fn lex_symbol(&mut self, start: usize) {
        let ch = self.bump().unwrap();
        let kind = match ch {
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            ',' => TokenKind::Comma,
            ':' => TokenKind::Colon,
            '@' => TokenKind::At,
            ';' => TokenKind::Semi,
            '.' => {
                if self.peek_byte() == Some(b'.') {
                    self.bump();
                    TokenKind::DotDot
                } else {
                    TokenKind::Dot
                }
            }
            '+' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::PlusEq
                } else {
                    TokenKind::Plus
                }
            }
            '-' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::MinusEq
                } else if self.peek_byte() == Some(b'>') {
                    self.bump();
                    TokenKind::Arrow
                } else {
                    TokenKind::Minus
                }
            }
            '*' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::StarEq
                } else {
                    TokenKind::Star
                }
            }
            '/' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::SlashEq
                } else {
                    TokenKind::Slash
                }
            }
            '%' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::PercentEq
                } else {
                    TokenKind::Percent
                }
            }
            '=' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::EqEq
                } else {
                    TokenKind::Eq
                }
            }
            '!' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::BangEq
                } else {
                    TokenKind::Bang
                }
            }
            '?' => TokenKind::Question,
            '<' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::LtEq
                } else {
                    TokenKind::Lt
                }
            }
            '>' => {
                if self.peek_byte() == Some(b'=') {
                    self.bump();
                    TokenKind::GtEq
                } else {
                    TokenKind::Gt
                }
            }
            '&' => {
                if self.peek_byte() == Some(b'&') {
                    self.bump();
                    TokenKind::AmpAmp
                } else {
                    self.error(self.span(start), "unexpected `&`; use `&&` for logical and");
                    TokenKind::AmpAmp
                }
            }
            '|' => {
                if self.peek_byte() == Some(b'|') {
                    self.bump();
                    TokenKind::PipePipe
                } else {
                    self.error(self.span(start), "unexpected `|`; use `||` for logical or");
                    TokenKind::PipePipe
                }
            }
            other => {
                // This scalar was consumed, not EOF. Keep subsequent tokens
                // available to the parser and the editor on malformed input.
                self.diagnostics.push(Diagnostic::error_code(
                    Some(self.file.clone()), self.span(start), UNEXPECTED_CHARACTER_CODE,
                    format!("unexpected character `{}`", other),
                ));
                return;
            }
        };
        self.push(kind, start);
    }
}
