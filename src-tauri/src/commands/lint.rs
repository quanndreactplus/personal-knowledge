const BROKEN_LINK_SUGGESTION_MIN_SCORE: f64 = 0.74;
const RELATED_PAGE_SUGGESTION_MIN_SCORE: f64 = 0.08;
const SAME_FOLDER_SCORE_BONUS: f64 = 0.08;
const SINGLE_CJK_TOKEN_WEIGHT: f64 = 0.35;
const SUGGESTION_TOKEN_WINDOW: usize = 4000;
const SAME_BASENAME_SCORE: f64 = 0.96;
const CONTAINS_TARGET_SCORE: f64 = 0.82;

fn normalize_path(p: &str) -> String {
    p.replace('\\', "/")
}

fn get_file_name(p: &str) -> String {
    normalize_path(p)
        .rsplit('/')
        .next()
        .unwrap_or(p)
        .to_string()
}

fn get_relative_path(full_path: &str, base_path: &str) -> String {
    let normal_full = normalize_path(full_path);
    let mut normal_base = normalize_path(base_path);
    while normal_base.ends_with('/') {
        normal_base.pop();
    }
    let prefix = format!("{normal_base}/");
    normal_full
        .strip_prefix(prefix.as_str())
        .map(|s| s.to_string())
        .unwrap_or(normal_full)
}

fn relative_to_slug(relative_path: &str) -> String {
    relative_path
        .strip_suffix(".md")
        .unwrap_or(relative_path)
        .to_string()
}

fn strip_suffix_ignore_case<'a>(value: &'a str, suffix: &str) -> &'a str {
    if value.len() < suffix.len() {
        return value;
    }
    let split_at = value.len() - suffix.len();
    // `.get()` returns None if `split_at` isn't a char boundary (e.g. it lands
    // inside a multi-byte UTF-8 character) instead of panicking like `value[split_at..]` would.
    match value.get(split_at..) {
        Some(tail) if tail.eq_ignore_ascii_case(suffix) => &value[..split_at],
        _ => value,
    }
}

fn normalize_link_target(target: &str) -> String {
    let normalized = normalize_path(target);
    // `.get(..5)` returns None instead of panicking when byte offset 5 isn't a
    // char boundary (e.g. a non-ASCII character straddles it) — this file's
    // CJK-aware tokenizer means non-ASCII wikilink targets are realistic input.
    let without_wiki_prefix = match normalized.get(..5) {
        Some(prefix) if prefix.eq_ignore_ascii_case("wiki/") => &normalized[5..],
        _ => normalized.as_str(),
    };
    strip_suffix_ignore_case(without_wiki_prefix, ".md")
        .trim()
        .to_lowercase()
}

fn extract_wikilinks(content: &str) -> Vec<String> {
    // Ports the TS regex `/\[\[([^\]|]+?)(?:\|[^\]]+?)?\]\]/g`: both the
    // target and the label exclude `]` entirely, so a lone `]` before the
    // closing `]]` invalidates the match rather than being swallowed into it.
    let chars: Vec<char> = content.chars().collect();
    let mut links = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' && i + 1 < chars.len() && chars[i + 1] == '[' {
            let mut j = i + 2;
            let mut inner = String::new();
            let mut closed = false;
            while j < chars.len() {
                if chars[j] == ']' {
                    if j + 1 < chars.len() && chars[j + 1] == ']' {
                        closed = true;
                    }
                    break;
                }
                inner.push(chars[j]);
                j += 1;
            }
            if closed {
                let target = inner.split('|').next().unwrap_or("").trim();
                if !target.is_empty() {
                    links.push(target.to_string());
                }
                i = j + 2;
                continue;
            }
        }
        i += 1;
    }
    links
}

fn extract_frontmatter_title(content: &str) -> Option<String> {
    let body = content.strip_prefix("---")?;
    let newline_idx = body.find('\n')?;
    if !body[..newline_idx].trim().is_empty() {
        return None;
    }
    let rest = &body[newline_idx + 1..];
    let end_idx = rest.find("\n---")?;
    let frontmatter = &rest[..end_idx];
    for line in frontmatter.lines() {
        if let Some(value) = line.trim_start().strip_prefix("title:") {
            let trimmed = value.trim().trim_matches(|c| c == '"' || c == '\'').trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn extract_title(content: &str, fallback_path: &str) -> String {
    if let Some(title) = extract_frontmatter_title(content) {
        return title;
    }
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("# ") {
            let heading = rest.trim();
            if !heading.is_empty() {
                return heading.to_string();
            }
        }
    }
    let name = get_file_name(fallback_path);
    let without_ext = strip_suffix_ignore_case(&name, ".md");
    // Ports the TS regex `/[-_]+/g`, which collapses runs of consecutive
    // separators into a single space rather than replacing each one
    // individually (which would leave double spaces for runs like `--`).
    let mut result = String::with_capacity(without_ext.len());
    let mut last_was_sep = false;
    for c in without_ext.chars() {
        if c == '-' || c == '_' {
            if !last_was_sep {
                result.push(' ');
            }
            last_was_sep = true;
        } else {
            result.push(c);
            last_was_sep = false;
        }
    }
    result
}

fn levenshtein(a: &str, b: &str) -> usize {
    if a == b {
        return 0;
    }
    let a_chars: Vec<char> = a.chars().collect();
    let b_chars: Vec<char> = b.chars().collect();
    if a_chars.is_empty() {
        return b_chars.len();
    }
    if b_chars.is_empty() {
        return a_chars.len();
    }
    let mut previous: Vec<usize> = (0..=b_chars.len()).collect();
    let mut current = vec![0usize; b_chars.len() + 1];
    for i in 1..=a_chars.len() {
        current[0] = i;
        for j in 1..=b_chars.len() {
            let cost = if a_chars[i - 1] == b_chars[j - 1] { 0 } else { 1 };
            current[j] = (current[j - 1] + 1)
                .min(previous[j] + 1)
                .min(previous[j - 1] + cost);
        }
        previous.copy_from_slice(&current);
    }
    previous[b_chars.len()]
}

fn string_similarity(a: &str, b: &str) -> f64 {
    let left = normalize_link_target(a);
    let right = normalize_link_target(b);
    if left.is_empty() || right.is_empty() {
        return 0.0;
    }
    if left == right {
        return 1.0;
    }
    let left_base = get_file_name(&left);
    let right_base = get_file_name(&right);
    if left_base == right_base {
        return SAME_BASENAME_SCORE;
    }
    if right.contains(&left) || left.contains(&right) {
        return CONTAINS_TARGET_SCORE;
    }
    if left_base.chars().count() < 5 || right_base.chars().count() < 5 {
        return 0.0;
    }
    let max_len = left_base.chars().count().max(right_base.chars().count());
    if max_len == 0 {
        return 0.0;
    }
    1.0 - (levenshtein(&left_base, &right_base) as f64 / max_len as f64)
}

fn tokenize_for_suggestion(text: &str) -> std::collections::HashSet<String> {
    fn flush(current: &mut String, tokens: &mut std::collections::HashSet<String>) {
        if current.is_empty() {
            return;
        }
        let token = std::mem::take(current);
        if token.chars().count() >= 2 {
            tokens.insert(token.clone());
        }
        if token.chars().any(|c| ('\u{3400}'..='\u{9fff}').contains(&c)) {
            for ch in token.chars() {
                tokens.insert(ch.to_string());
            }
        }
    }

    let mut tokens = std::collections::HashSet::new();
    let mut current = String::new();
    for c in text.to_lowercase().chars() {
        if c.is_alphanumeric() {
            current.push(c);
        } else {
            flush(&mut current, &mut tokens);
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_path_converts_backslashes() {
        assert_eq!(normalize_path("wiki\\entities\\foo.md"), "wiki/entities/foo.md");
        assert_eq!(normalize_path("wiki/entities/foo.md"), "wiki/entities/foo.md");
    }

    #[test]
    fn get_file_name_returns_last_segment() {
        assert_eq!(get_file_name("wiki/entities/foo.md"), "foo.md");
        assert_eq!(get_file_name("foo.md"), "foo.md");
    }

    #[test]
    fn get_relative_path_strips_base_prefix() {
        assert_eq!(
            get_relative_path("/proj/wiki/entities/foo.md", "/proj/wiki"),
            "entities/foo.md"
        );
        assert_eq!(get_relative_path("/proj/wiki", "/proj/wiki"), "/proj/wiki");
    }

    #[test]
    fn relative_to_slug_strips_md_extension() {
        assert_eq!(relative_to_slug("entities/foo.md"), "entities/foo");
        assert_eq!(relative_to_slug("entities/foo"), "entities/foo");
    }

    #[test]
    fn normalize_link_target_strips_prefix_suffix_and_case() {
        assert_eq!(normalize_link_target("Wiki/Entities/Foo.MD"), "entities/foo");
        assert_eq!(normalize_link_target("entities/foo"), "entities/foo");
        assert_eq!(normalize_link_target("  Foo  "), "foo");
    }

    #[test]
    fn extract_wikilinks_parses_targets_and_ignores_labels() {
        let content = "See [[transformer]] and [[Attention Mechanism|attention]].";
        assert_eq!(
            extract_wikilinks(content),
            vec!["transformer".to_string(), "Attention Mechanism".to_string()]
        );
    }

    #[test]
    fn extract_wikilinks_returns_empty_for_no_links() {
        assert!(extract_wikilinks("Plain text, no links here.").is_empty());
    }

    #[test]
    fn extract_wikilinks_rejects_stray_closing_bracket_in_target() {
        // Mirrors the TS regex `/\[\[([^\]|]+?)(?:\|[^\]]+?)?\]\]/g`, whose
        // char class excludes `]` from the target — a lone `]` before the
        // closing `]]` means this isn't a well-formed wikilink at all.
        assert!(extract_wikilinks("[[foo]bar]]").is_empty());
    }

    #[test]
    fn extract_wikilinks_rejects_stray_closing_bracket_in_label() {
        assert!(extract_wikilinks("[[a|b]c]]").is_empty());
    }

    #[test]
    fn extract_title_prefers_frontmatter_title() {
        let content = "---\ntitle: Transformer\n---\n# Ignored Heading\nBody.";
        assert_eq!(extract_title(content, "transformer.md"), "Transformer");
    }

    #[test]
    fn extract_title_falls_back_to_heading() {
        let content = "# Attention Mechanism\nBody text.";
        assert_eq!(extract_title(content, "attention.md"), "Attention Mechanism");
    }

    #[test]
    fn extract_title_falls_back_to_file_name() {
        let content = "No frontmatter, no heading.";
        assert_eq!(extract_title(content, "my-page_name.md"), "my page name");
    }

    #[test]
    fn extract_title_collapses_consecutive_separators_in_file_name() {
        // Mirrors the TS regex `/[-_]+/g`, which collapses runs of
        // consecutive separators into a single space rather than replacing
        // each character individually (which would leave double spaces).
        let content = "No frontmatter.";
        assert_eq!(
            extract_title(content, "my--file__name.md"),
            "my file name"
        );
    }

    #[test]
    fn levenshtein_counts_edits() {
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("same", "same"), 0);
        assert_eq!(levenshtein("", "abc"), 3);
    }

    #[test]
    fn string_similarity_matches_same_basename() {
        assert_eq!(string_similarity("entities/foo", "other/foo"), 0.96);
    }

    #[test]
    fn string_similarity_scores_close_typo_above_threshold() {
        let score = string_similarity("transfomer", "transformer.md");
        assert!(score >= 0.74, "expected >= 0.74, got {score}");
    }

    #[test]
    fn string_similarity_scores_unrelated_short_strings_zero() {
        assert_eq!(string_similarity("cat", "bat"), 0.0);
    }

    #[test]
    fn tokenize_for_suggestion_splits_words_by_length() {
        let tokens = tokenize_for_suggestion("Attention Is All You Need");
        assert!(tokens.contains("attention"));
        assert!(tokens.contains("need"));
        assert!(tokens.contains("is")); // "is" has length 2, so the TS rule `token.length >= 2` keeps it
    }

    #[test]
    fn tokenize_for_suggestion_expands_cjk_characters() {
        let tokens = tokenize_for_suggestion("注意力机制");
        assert!(tokens.contains("注意力机制")); // whole run is kept as a token too
        assert!(tokens.contains("注"));
        assert!(tokens.contains("意"));
        assert!(tokens.contains("力"));
        assert!(tokens.contains("机"));
        assert!(tokens.contains("制"));
    }
}
