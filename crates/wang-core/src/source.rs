use std::path::{Path, PathBuf};
use std::sync::Arc;

/// A byte range inside a source file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self {
            start: start as u32,
            end: end as u32,
        }
    }

    pub fn join(self, other: Span) -> Span {
        Span {
            start: self.start.min(other.start),
            end: self.end.max(other.end),
        }
    }
}

/// One source file with a precomputed line index.
#[derive(Debug)]
pub struct SourceFile {
    pub path: PathBuf,
    pub text: String,
    line_starts: Vec<usize>,
}

impl SourceFile {
    pub fn new(path: impl Into<PathBuf>, text: impl Into<String>) -> Arc<Self> {
        let text = text.into();
        let mut line_starts = vec![0];
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(i + 1);
            }
        }
        Arc::new(Self {
            path: path.into(),
            text,
            line_starts,
        })
    }

    /// Byte offset of the first source character, after an optional UTF-8 BOM.
    pub(crate) fn code_start(&self) -> usize {
        if self.text.starts_with('\u{feff}') { 3 } else { 0 }
    }

    /// 1-based line and scalar column. Encoding BOM is not a column.
    pub fn line_col(&self, offset: u32) -> (usize, usize) {
        let offset = floor_char_boundary(&self.text, offset as usize);
        let line_idx = match self.line_starts.binary_search(&offset) {
            Ok(i) => i,
            Err(i) => i - 1,
        };
        let line_start = if line_idx == 0 {
            self.code_start().min(offset)
        } else {
            floor_char_boundary(&self.text, self.line_starts[line_idx]).min(offset)
        };
        let col = self.text[line_start..offset].chars().count() + 1;
        (line_idx + 1, col)
    }

    pub fn line_text(&self, line: usize) -> &str {
        if line == 0 || line > self.line_starts.len() {
            return "";
        }
        let start = if line == 1 { self.code_start() } else { self.line_starts[line - 1] };
        let end = self
            .line_starts
            .get(line)
            .copied()
            .unwrap_or(self.text.len());
        self.text[start..end].trim_end_matches(['\n', '\r'])
    }

    pub fn display_path(&self) -> String {
        plain_path(&self.path).to_string_lossy().to_string()
    }
}

/// Clamp a byte offset to a UTF-8 character boundary at or below it.
fn floor_char_boundary(text: &str, mut offset: usize) -> usize {
    offset = offset.min(text.len());
    while offset > 0 && !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

/// Strip the Windows `\\?\` device prefix from a path. UNC paths are restored
/// to their `\\server\share` form; everything else keeps its textual form.
///
/// This is the shared prefix-stripping routine for the wasm bundle serializer
/// and diagnostics, so a `\\?\` prefix never leaks into a module key or a
/// displayed path.
pub fn plain_path(path: &Path) -> PathBuf {
    let text = path.display().to_string();
    let cleaned = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{}", rest)
    } else {
        text.strip_prefix(r"\\?\").unwrap_or(&text).to_string()
    };
    PathBuf::from(cleaned)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub file: Option<Arc<SourceFile>>,
    pub span: Option<Span>,
    pub notes: Vec<String>,
    /// Stable machine-readable error code (for example `E_MODULE_DENIED`).
    /// `None` for diagnostics without a registered code.
    pub code: Option<String>,
}

impl Diagnostic {
    pub fn error(file: Option<Arc<SourceFile>>, span: Span, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
            file,
            span: Some(span),
            notes: Vec::new(),
            code: None,
        }
    }

    pub fn error_code(
        file: Option<Arc<SourceFile>>,
        span: Span,
        code: &str,
        message: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
            file,
            span: Some(span),
            notes: Vec::new(),
            code: Some(code.to_string()),
        }
    }

    pub fn error_plain(message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Error,
            message: message.into(),
            file: None,
            span: None,
            notes: Vec::new(),
            code: None,
        }
    }

    pub fn warning(file: Option<Arc<SourceFile>>, span: Span, message: impl Into<String>) -> Self {
        Self {
            severity: Severity::Warning,
            message: message.into(),
            file,
            span: Some(span),
            notes: Vec::new(),
            code: None,
        }
    }

    pub fn with_note(mut self, note: impl Into<String>) -> Self {
        self.notes.push(note.into());
        self
    }

    pub fn render(&self) -> String {
        let mut out = String::new();
        let label = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let code = self
            .code
            .as_deref()
            .map(|c| format!("[{}] ", c))
            .unwrap_or_default();
        out.push_str(&format!("{}: {}{}\n", label, code, self.message));
        if let (Some(file), Some(span)) = (&self.file, self.span) {
            let (line, col) = file.line_col(span.start);
            out.push_str(&format!(
                "  --> {}:{}:{}\n",
                file.display_path(),
                line,
                col
            ));
            let line_text = file.line_text(line);
            let gutter = format!("{}", line);
            let pad = " ".repeat(gutter.len());
            out.push_str(&format!("{} |\n", pad));
            out.push_str(&format!("{} | {}\n", gutter, line_text));
            let start_col = col.saturating_sub(1);
            let width = {
                let start = floor_char_boundary(&file.text, span.start as usize);
                let end = floor_char_boundary(&file.text, span.end as usize).max(start);
                let slice = &file.text[start..end];
                slice.chars().count().max(1)
            };
            out.push_str(&format!(
                "{} | {}{}\n",
                pad,
                " ".repeat(start_col),
                "^".repeat(width.min(line_text.chars().count().saturating_sub(start_col)).max(1))
            ));
        }
        for note in &self.notes {
            out.push_str(&format!("  = note: {}\n", note));
        }
        out
    }
}

/// One machine-readable JSON record for this diagnostic. Output is
/// deterministic: field order and note order are fixed.
impl Diagnostic {
    pub fn json_line(&self) -> String {
        let (line, column, end_line, end_column) = match (&self.file, self.span) {
            (Some(file), Some(span)) => {
                let (l, c) = file.line_col(span.start);
                let (el, ec) = file.line_col(span.end);
                (Some(l), Some(c), Some(el), Some(ec))
            }
            _ => (None, None, None, None),
        };
        let file = self.file.as_ref().map(|f| f.display_path());
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        let value = serde_json::json!({
            "code": self.code,
            "severity": severity,
            "message": self.message,
            "file": file,
            "line": line,
            "column": column,
            "end_line": end_line,
            "end_column": end_column,
            "notes": self.notes,
        });
        value.to_string()
    }
}

pub fn render_diagnostics_json(diags: &[Diagnostic]) -> String {
    diags.iter().map(|d| d.json_line()).collect::<Vec<_>>().join("\n")
}

pub fn has_errors(diags: &[Diagnostic]) -> bool {
    diags.iter().any(|d| d.severity == Severity::Error)
}

pub fn render_diagnostics(diags: &[Diagnostic]) -> String {
    let mut out = String::new();
    for d in diags {
        out.push_str(&d.render());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_col_clamps_offsets_inside_multibyte_chars() {
        // "ab的cd": '的' occupies bytes 2..5. Offsets 3/4 are mid-character and
        // used to panic when slicing the line prefix.
        let file = SourceFile::new("cn.wang", "ab的cd\n下一行");
        for offset in 2..=4 {
            assert_eq!(file.line_col(offset), (1, 3));
        }
        assert_eq!(file.line_col(5), (1, 4));
        assert_eq!(file.line_col(6), (1, 5));
        assert_eq!(file.line_col(7), (1, 6));
        // Past EOF and mid-character on line 2 both clamp safely.
        assert_eq!(file.line_col(10), (2, 1));
        assert_eq!(file.line_col(11), (2, 2));
        assert_eq!(file.line_col(u32::MAX), (2, 4));
    }

    #[test]
    fn diagnostic_render_and_json_accept_mid_char_spans() {
        let file = SourceFile::new("中文.wang", "let 名字 = 1\nlet 的二 = 2\n");
        let bytes = file.text.as_bytes();
        let char_start = 5; // inside '名' (bytes 4..7)
        assert!(!file.text.is_char_boundary(char_start));
        let diag = Diagnostic::error(Some(file.clone()), Span::new(char_start, char_start + 1), "坏字符边界");
        let rendered = diag.render();
        assert!(rendered.contains("中文.wang"));
        assert!(rendered.contains("坏字符边界"));
        let json = diag.json_line();
        assert!(json.contains("\"line\":1"));
        assert!(json.contains("\"column\":5"));
    }

    #[test]
    fn line_text_handles_bom_and_chinese() {
        let file = SourceFile::new("bom.wang", "\u{feff}名字 = 1\n第二行\n");
        assert_eq!(file.line_col(3), (1, 1));
        assert_eq!(file.line_col(5), (1, 1)); // mid '名' clamps to start
        assert_eq!(file.line_col(6), (1, 2)); // after '名'
        assert_eq!(file.line_text(1), "名字 = 1");
        assert_eq!(file.line_text(2), "第二行");
    }
}
