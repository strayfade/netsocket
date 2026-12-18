#[derive(Clone, Debug, PartialEq)]
pub enum Inline {
    Text(String),
    Bold(String),
    Italic(String),
    Code(String),
    Link { text: String, url: String },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Vec<Inline>),
    Heading { level: u8, inlines: Vec<Inline> },
    CodeBlock { language: String, text: String },
    ListItem { marker: String, indent: u8, inlines: Vec<Inline> },
    Quote(Vec<Inline>),
    Rule,
}

pub fn parse_markdown(text: &str) -> Vec<Block> {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let mut blocks = Vec::new();
    let mut paragraph: Vec<&str> = Vec::new();
    let mut i = 0usize;

    fn flush_paragraph(paragraph: &mut Vec<&str>, blocks: &mut Vec<Block>) {
        if paragraph.is_empty() {
            return;
        }
        let joined = paragraph.join("\n");
        paragraph.clear();
        let inlines = parse_inlines(&joined);
        if !inlines.is_empty() {
            blocks.push(Block::Paragraph(inlines));
        }
    }

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            i += 1;
            continue;
        }

        // Fenced code block.
        let leading = line.trim_start();
        if leading.starts_with("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            let fence_len = leading.chars().take_while(|c| *c == '`').count();
            let info = leading[fence_len..].trim();
            let language = info.split_whitespace().next().unwrap_or("").to_string();
            let mut code_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() {
                let candidate = lines[i].trim_start();
                let ticks = candidate.chars().take_while(|c| *c == '`').count();
                if ticks >= fence_len && candidate[ticks..].trim().is_empty() {
                    i += 1;
                    break;
                }
                code_lines.push(lines[i]);
                i += 1;
            }
            blocks.push(Block::CodeBlock {
                language,
                text: code_lines.join("\n"),
            });
            continue;
        }

        // ATX heading.
        if let Some((level, content)) = parse_heading(line) {
            flush_paragraph(&mut paragraph, &mut blocks);
            let inlines = parse_inlines(content);
            blocks.push(Block::Heading { level, inlines });
            i += 1;
            continue;
        }

        // Horizontal rule.
        if is_rule(line) {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(Block::Rule);
            i += 1;
            continue;
        }

        // Block quote (merge consecutive quote lines).
        if trimmed.starts_with('>') {
            flush_paragraph(&mut paragraph, &mut blocks);
            let mut quote_parts: Vec<String> = Vec::new();
            while i < lines.len() {
                let qline = lines[i].trim_start();
                if !qline.starts_with('>') {
                    break;
                }
                let mut rest = &qline[1..];
                if let Some(stripped) = rest.strip_prefix(' ') {
                    rest = stripped;
                }
                quote_parts.push(rest.trim().to_string());
                i += 1;
            }
            let joined = quote_parts
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" ");
            let inlines = parse_inlines(&joined);
            blocks.push(Block::Quote(inlines));
            continue;
        }

        // List item.
        if let Some((marker, indent, content)) = parse_list_marker(line) {
            flush_paragraph(&mut paragraph, &mut blocks);
            let inlines = parse_inlines(content);
            blocks.push(Block::ListItem {
                marker,
                indent,
                inlines,
            });
            i += 1;
            continue;
        }

        paragraph.push(line);
        i += 1;
    }

    flush_paragraph(&mut paragraph, &mut blocks);
    blocks
}

fn parse_heading(line: &str) -> Option<(u8, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|c| *c == '#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = &trimmed[hashes..];
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return None;
    }
    let mut content = rest.trim();
    let without_closing = content.trim_end_matches('#');
    if without_closing.len() != content.len()
        && (without_closing.is_empty() || without_closing.ends_with(char::is_whitespace))
    {
        content = without_closing.trim_end();
    }
    Some((hashes as u8, content))
}

fn is_rule(line: &str) -> bool {
    let chars: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    if chars.len() < 3 {
        return false;
    }
    let first = chars[0];
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    chars.iter().all(|c| *c == first)
}

fn parse_list_marker(line: &str) -> Option<(String, u8, &str)> {
    let mut indent = 0usize;
    let mut byte_pos = 0usize;
    for ch in line.chars() {
        if ch == ' ' {
            indent += 1;
            byte_pos += 1;
        } else if ch == '\t' {
            indent += 4;
            byte_pos += 1;
        } else {
            break;
        }
    }
    let rest = &line[byte_pos..];
    if rest.is_empty() {
        return None;
    }
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if matches!(first, '-' | '*' | '+') {
        let after = &rest[first.len_utf8()..];
        if after.is_empty() || after.starts_with(char::is_whitespace) {
            return Some((
                first.to_string(),
                indent.min(255) as u8,
                after.trim_start(),
            ));
        }
        return None;
    }
    if first.is_ascii_digit() {
        let mut end = 0usize;
        for (idx, ch) in rest.char_indices() {
            if ch.is_ascii_digit() {
                end = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        let after_digits = &rest[end..];
        let mut after_chars = after_digits.chars();
        if let Some(delim) = after_chars.next() {
            if delim == '.' || delim == ')' {
                let after = &after_digits[delim.len_utf8()..];
                if after.is_empty() || after.starts_with(char::is_whitespace) {
                    let marker = format!("{}{}", &rest[..end], delim);
                    return Some((marker, indent.min(255) as u8, after.trim_start()));
                }
            }
        }
    }
    None
}

fn push_text(out: &mut Vec<Inline>, text: &str) {
    if text.is_empty() {
        return;
    }
    if let Some(Inline::Text(existing)) = out.last_mut() {
        existing.push_str(text);
    } else {
        out.push(Inline::Text(text.to_string()));
    }
}

fn find_sequence(chars: &[char], start: usize, needle: &[char]) -> Option<usize> {
    if needle.is_empty() || start >= chars.len() {
        return None;
    }
    let mut i = start;
    while i + needle.len() <= chars.len() {
        if chars[i..i + needle.len()] == *needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

pub fn parse_inlines(text: &str) -> Vec<Inline> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut out: Vec<Inline> = Vec::new();
    let mut i = 0usize;
    while i < n {
        let ch = chars[i];
        // Backslash escape of punctuation.
        if ch == '\\' && i + 1 < n {
            let next = chars[i + 1];
            if next.is_ascii_punctuation() {
                let mut escaped = String::new();
                escaped.push(next);
                push_text(&mut out, &escaped);
                i += 2;
                continue;
            }
        }
        // Inline code.
        if ch == '`' {
            let run_start = i;
            while i < n && chars[i] == '`' {
                i += 1;
            }
            let run_len = i - run_start;
            let needle = vec!['`'; run_len];
            if let Some(close) = find_sequence(&chars, i, &needle) {
                let content: String = chars[i..close].iter().collect();
                out.push(Inline::Code(content));
                i = close + run_len;
                continue;
            } else {
                let literal: String = chars[run_start..i].iter().collect();
                push_text(&mut out, &literal);
                continue;
            }
        }
        // Bold **text**
        if ch == '*' && i + 1 < n && chars[i + 1] == '*' {
            if let Some(close) = find_sequence(&chars, i + 2, &['*', '*']) {
                if close > i + 2 {
                    let content: String = chars[i + 2..close].iter().collect();
                    out.push(Inline::Bold(content));
                    i = close + 2;
                    continue;
                }
            }
            // Unclosed bold marker: keep both stars as literal text.
            push_text(&mut out, "**");
            i += 2;
            continue;
        }
        // Italic *text*
        if ch == '*' {
            if let Some(close) = find_sequence(&chars, i + 1, &['*']) {
                if close > i + 1 {
                    let content: String = chars[i + 1..close].iter().collect();
                    out.push(Inline::Italic(content));
                    i = close + 1;
                    continue;
                }
            }
            push_text(&mut out, "*");
            i += 1;
            continue;
        }
        // Italic _text_ (only at word boundaries so snake_case survives).
        if ch == '_' {
            let prev_is_word = i > 0
                && (chars[i - 1].is_alphanumeric() || chars[i - 1] == '_');
            if !prev_is_word {
                let mut close_pos = None;
                let mut j = i + 1;
                while j < n {
                    if chars[j] == '_' {
                        let next_is_word = j + 1 < n
                            && (chars[j + 1].is_alphanumeric() || chars[j + 1] == '_');
                        if !next_is_word {
                            close_pos = Some(j);
                            break;
                        }
                    }
                    j += 1;
                }
                if let Some(close) = close_pos {
                    if close > i + 1 {
                        let content: String = chars[i + 1..close].iter().collect();
                        out.push(Inline::Italic(content));
                        i = close + 1;
                        continue;
                    }
                }
            }
            push_text(&mut out, "_");
            i += 1;
            continue;
        }
        // Link [text](url)
        if ch == '[' {
            if let Some(close_bracket) = find_sequence(&chars, i + 1, &[']']) {
                if close_bracket + 1 < n && chars[close_bracket + 1] == '(' {
                    if let Some(close_paren) = find_sequence(&chars, close_bracket + 2, &[')']) {
                        let link_text: String = chars[i + 1..close_bracket].iter().collect();
                        let url: String = chars[close_bracket + 2..close_paren]
                            .iter()
                            .collect::<String>()
                            .trim()
                            .to_string();
                        out.push(Inline::Link {
                            text: link_text,
                            url,
                        });
                        i = close_paren + 1;
                        continue;
                    }
                }
            }
            push_text(&mut out, "[");
            i += 1;
            continue;
        }
        let mut literal = String::new();
        literal.push(ch);
        push_text(&mut out, &literal);
        i += 1;
    }
    out
}

pub fn inline_text(items: &[Inline]) -> String {
    let mut out = String::new();
    for item in items {
        match item {
            Inline::Text(text) | Inline::Bold(text) | Inline::Italic(text) | Inline::Code(text) => {
                out.push_str(text)
            }
            Inline::Link { text, url } => {
                let text_trim = text.trim();
                let url_trim = url.trim();
                if text_trim.is_empty() {
                    out.push_str(url_trim);
                } else if url_trim.is_empty() || text_trim == url_trim {
                    out.push_str(text);
                } else {
                    out.push_str(text);
                    out.push_str(" (");
                    out.push_str(url_trim);
                    out.push(')');
                }
            }
        }
    }
    out
}

pub fn plain_text(text: &str) -> String {
    let blocks = parse_markdown(text);
    let mut parts: Vec<String> = Vec::new();
    for block in blocks {
        match block {
            Block::Paragraph(inlines) | Block::Heading { inlines, .. } => {
                let content = inline_text(&inlines);
                if !content.is_empty() {
                    parts.push(content);
                }
            }
            Block::CodeBlock { text, .. } => {
                if !text.is_empty() {
                    parts.push(text);
                }
            }
            Block::ListItem {
                marker,
                indent,
                inlines,
            } => {
                let content = inline_text(&inlines);
                let mut line = String::new();
                for _ in 0..indent {
                    line.push(' ');
                }
                line.push_str(&marker);
                if !content.is_empty() {
                    line.push(' ');
                    line.push_str(&content);
                }
                parts.push(line);
            }
            Block::Quote(inlines) => {
                let content = inline_text(&inlines);
                if !content.is_empty() {
                    parts.push(content);
                }
            }
            Block::Rule => {}
        }
    }
    parts.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_blocks() {
        let md = "# Title\n\nHello **bold** and *it* with `code` and [link](https://example.com).\n\n- one\n  * two\n1. first\n\n> quoted *line*\n\n---\n\n```rust\nfn main() {}\n```";
        let blocks = parse_markdown(md);
        assert_eq!(
            blocks[0],
            Block::Heading {
                level: 1,
                inlines: vec![Inline::Text("Title".into())]
            }
        );
        assert_eq!(
            blocks[1],
            Block::Paragraph(vec![
                Inline::Text("Hello ".into()),
                Inline::Bold("bold".into()),
                Inline::Text(" and ".into()),
                Inline::Italic("it".into()),
                Inline::Text(" with ".into()),
                Inline::Code("code".into()),
                Inline::Text(" and ".into()),
                Inline::Link {
                    text: "link".into(),
                    url: "https://example.com".into()
                },
                Inline::Text(".".into()),
            ])
        );
        assert_eq!(
            blocks[2],
            Block::ListItem {
                marker: "-".into(),
                indent: 0,
                inlines: vec![Inline::Text("one".into())]
            }
        );
        assert_eq!(
            blocks[3],
            Block::ListItem {
                marker: "*".into(),
                indent: 2,
                inlines: vec![Inline::Text("two".into())]
            }
        );
        assert_eq!(
            blocks[4],
            Block::ListItem {
                marker: "1.".into(),
                indent: 0,
                inlines: vec![Inline::Text("first".into())]
            }
        );
        assert_eq!(
            blocks[5],
            Block::Quote(vec![
                Inline::Text("quoted ".into()),
                Inline::Italic("line".into())
            ])
        );
        assert_eq!(blocks[6], Block::Rule);
        assert_eq!(
            blocks[7],
            Block::CodeBlock {
                language: "rust".into(),
                text: "fn main() {}".into()
            }
        );
        assert_eq!(blocks.len(), 8);
    }

    #[test]
    fn inline_details_and_unclosed() {
        assert_eq!(
            parse_inlines("**unclosed and *also"),
            vec![Inline::Text("**unclosed and *also".into())]
        );
        assert_eq!(
            parse_inlines("**completely unclosed"),
            vec![Inline::Text("**completely unclosed".into())]
        );
        assert_eq!(parse_inlines("`oops"), vec![Inline::Text("`oops".into())]);
        assert_eq!(
            parse_inlines("[text](url"),
            vec![Inline::Text("[text](url".into())]
        );
        assert_eq!(
            parse_inlines("_under_score_ stays snake_case_name"),
            vec![
                Inline::Italic("under_score".into()),
                Inline::Text(" stays snake_case_name".into())
            ]
        );
        assert_eq!(
            parse_inlines("**unclosed *inner*"),
            vec![
                Inline::Text("**unclosed ".into()),
                Inline::Italic("inner".into())
            ]
        );
        assert_eq!(
            parse_inlines("a **b** c"),
            vec![
                Inline::Text("a ".into()),
                Inline::Bold("b".into()),
                Inline::Text(" c".into())
            ]
        );
        assert_eq!(parse_inlines(""), Vec::<Inline>::new());
    }

    #[test]
    fn headings_levels_and_closing_hashes() {
        assert_eq!(
            parse_markdown("### Hello ###"),
            vec![Block::Heading {
                level: 3,
                inlines: vec![Inline::Text("Hello".into())]
            }]
        );
        assert!(parse_markdown("#tag").is_empty() || matches!(parse_markdown("#tag")[0], Block::Paragraph(_)));
    }

    #[test]
    fn unclosed_code_fence_tolerated() {
        let blocks = parse_markdown("```\nlet x = 1;\n```\n```py\nprint(1)");
        assert_eq!(
            blocks,
            vec![
                Block::CodeBlock {
                    language: "".into(),
                    text: "let x = 1;".into()
                },
                Block::CodeBlock {
                    language: "py".into(),
                    text: "print(1)".into()
                }
            ]
        );
    }

    #[test]
    fn plain_text_flattens() {
        let text = "# Hi\n\n**Bold** and `code` see [docs](https://x.dev) or [https://y.dev](https://y.dev).\n\n- item\n\n1. num\n\n> quote\n\n---\n\n```\nraw\n```";
        assert_eq!(
            plain_text(text),
            "Hi\nBold and code see docs (https://x.dev) or https://y.dev.\n- item\n1. num\nquote\nraw"
        );
        assert_eq!(
            inline_text(&parse_inlines("[same](same)")),
            "same"
        );
    }

    #[test]
    fn multi_line_paragraph_and_crlf() {
        let blocks = parse_markdown("line one\r\nline two\r\n\r\nnext");
        assert_eq!(
            blocks,
            vec![
                Block::Paragraph(vec![Inline::Text("line one\nline two".into())]),
                Block::Paragraph(vec![Inline::Text("next".into())]),
            ]
        );
    }
}
