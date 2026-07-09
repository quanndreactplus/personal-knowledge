use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;

use serde::Serialize;
use walkdir::WalkDir;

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

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct LintResult {
    pub r#type: &'static str,
    pub severity: &'static str,
    pub page: String,
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broken_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_source: Option<String>,
}

struct PageData {
    short_name: String,
    slug: String,
    title: String,
    outlinks: Vec<String>,
    tokens: HashSet<String>,
}

enum SuggestDirection {
    Source,
    Target,
}

fn first_segment(path: &str) -> &str {
    path.split('/').next().unwrap_or(path)
}

fn suggest_broken_target(pages: &[PageData], target: &str) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (i, candidate) in pages.iter().enumerate() {
        let score = string_similarity(target, &candidate.slug)
            .max(string_similarity(target, &candidate.short_name))
            .max(string_similarity(target, &candidate.title));
        if score > best.map(|(_, s)| s).unwrap_or(0.0) {
            best = Some((i, score));
        }
    }
    best.filter(|(_, score)| *score >= BROKEN_LINK_SUGGESTION_MIN_SCORE)
        .map(|(i, _)| i)
}

fn suggest_related_page(
    pages: &[PageData],
    page_idx: usize,
    direction: SuggestDirection,
) -> Option<usize> {
    let page = &pages[page_idx];
    let existing_outlinks: HashSet<String> =
        page.outlinks.iter().map(|l| normalize_link_target(l)).collect();
    let mut best: Option<(usize, f64)> = None;
    for (i, candidate) in pages.iter().enumerate() {
        if i == page_idx || candidate.short_name == page.short_name {
            continue;
        }
        if matches!(direction, SuggestDirection::Target) {
            let candidate_keys = [
                normalize_link_target(&candidate.slug),
                normalize_link_target(&candidate.short_name),
                normalize_link_target(&strip_suffix_ignore_case(
                    &get_file_name(&candidate.short_name),
                    ".md",
                ).to_string()),
            ];
            if candidate_keys.iter().any(|k| existing_outlinks.contains(k)) {
                continue;
            }
        }
        let mut overlap = 0.0;
        for token in &page.tokens {
            if candidate.tokens.contains(token) {
                overlap += if token.chars().count() > 1 { 1.0 } else { SINGLE_CJK_TOKEN_WEIGHT };
            }
        }
        if overlap == 0.0 {
            continue;
        }
        let folder_bonus = if first_segment(&page.short_name) == first_segment(&candidate.short_name) {
            SAME_FOLDER_SCORE_BONUS
        } else {
            0.0
        };
        let denom = ((page.tokens.len().max(1)) as f64 * (candidate.tokens.len().max(1)) as f64).sqrt();
        let score = overlap / denom + folder_bonus;
        if score > best.map(|(_, s)| s).unwrap_or(0.0) {
            best = Some((i, score));
        }
    }
    best.filter(|(_, score)| *score >= RELATED_PAGE_SUGGESTION_MIN_SCORE)
        .map(|(i, _)| i)
}

pub fn run_structural_lint(project_path: &str) -> Vec<LintResult> {
    let root = normalize_path(project_path);
    let wiki_root = format!("{root}/wiki");
    if !Path::new(&wiki_root).is_dir() {
        return Vec::new();
    }

    // WalkDir yields entries in raw filesystem order, which is OS/filesystem-
    // dependent and not guaranteed stable across runs. Sort by path up front
    // (mirroring the sorted `listDirectory` used by the TS reference) so that
    // `pages` ordering — and therefore slug/inbound bookkeeping, suggestion
    // tie-breaks, and the final `LintResult` order — is deterministic and
    // diffable across platforms and runs.
    let mut entries: Vec<_> = WalkDir::new(&wiki_root).into_iter().filter_map(Result::ok).collect();
    entries.sort_by(|a, b| a.path().cmp(b.path()));

    let mut pages: Vec<PageData> = Vec::new();
    for entry in entries {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) != Some("md") {
            continue;
        }
        let file_name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if file_name == "index.md" || file_name == "log.md" {
            continue;
        }
        let Ok(content) = fs::read_to_string(path) else {
            continue;
        };
        let short_name = get_relative_path(&normalize_path(&path.to_string_lossy()), &wiki_root);
        let slug = relative_to_slug(&short_name);
        let title = extract_title(&content, &short_name);
        let outlinks = extract_wikilinks(&content);
        let slug_name = get_file_name(&slug);
        let window: String = content.chars().take(SUGGESTION_TOKEN_WINDOW).collect();
        let tokens = tokenize_for_suggestion(&format!("{title}\n{slug_name}\n{window}"));
        pages.push(PageData { short_name, slug, title, outlinks, tokens });
    }

    let mut slug_map: HashMap<String, usize> = HashMap::new();
    for (i, p) in pages.iter().enumerate() {
        slug_map.insert(p.slug.to_lowercase(), i);
        slug_map.insert(get_file_name(&p.slug).to_lowercase(), i);
    }

    let mut inbound_counts: HashMap<String, usize> = HashMap::new();
    for p in &pages {
        for link in &p.outlinks {
            let lookup = link.to_lowercase();
            let target = if let Some(&idx) = slug_map.get(&lookup) {
                relative_to_slug(&pages[idx].short_name).to_lowercase()
            } else {
                lookup
            };
            *inbound_counts.entry(target).or_insert(0) += 1;
        }
    }

    let mut results = Vec::new();
    for (i, p) in pages.iter().enumerate() {
        let inbound = inbound_counts.get(&p.slug.to_lowercase()).copied().unwrap_or(0);
        if inbound == 0 {
            let suggested_source = suggest_related_page(&pages, i, SuggestDirection::Source)
                .map(|j| pages[j].short_name.clone());
            results.push(LintResult {
                r#type: "orphan",
                severity: "info",
                page: p.short_name.clone(),
                detail: "No other pages link to this page.".to_string(),
                broken_target: None,
                suggested_target: None,
                suggested_source,
            });
        }

        if p.outlinks.is_empty() {
            let suggested_target = suggest_related_page(&pages, i, SuggestDirection::Target)
                .map(|j| pages[j].short_name.clone());
            results.push(LintResult {
                r#type: "no-outlinks",
                severity: "info",
                page: p.short_name.clone(),
                detail: "This page has no [[wikilink]] references to other pages.".to_string(),
                broken_target: None,
                suggested_target,
                suggested_source: None,
            });
        }

        for link in &p.outlinks {
            let lookup = link.to_lowercase();
            let basename = strip_suffix_ignore_case(&get_file_name(link), ".md").to_lowercase();
            let exists = slug_map.contains_key(&lookup) || slug_map.contains_key(&basename);
            if !exists {
                let suggested_target =
                    suggest_broken_target(&pages, link).map(|j| pages[j].short_name.clone());
                results.push(LintResult {
                    r#type: "broken-link",
                    severity: "warning",
                    page: p.short_name.clone(),
                    detail: format!("Broken link: [[{link}]] — target page not found."),
                    broken_target: Some(link.clone()),
                    suggested_target,
                    suggested_source: None,
                });
            }
        }
    }

    results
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

    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_wiki_dir(name: &str) -> std::path::PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("llm-wiki-lint-test-{name}-{nanos}-{seq}"));
        std::fs::create_dir_all(dir.join("wiki")).unwrap();
        dir
    }

    fn write_page(project_dir: &std::path::Path, rel_path: &str, content: &str) {
        let full = project_dir.join("wiki").join(rel_path);
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(full, content).unwrap();
    }

    #[test]
    fn structural_lint_suggests_closest_page_for_broken_wikilink() {
        let dir = temp_wiki_dir("broken-link");
        write_page(&dir, "transformer.md", "---\ntitle: Transformer\n---\n# Transformer\nAttention model.");
        write_page(&dir, "attention.md", "# Attention\nSee [[transfomer]] for the architecture.");

        let results = run_structural_lint(dir.to_str().unwrap());
        let broken = results.iter().find(|r| r.r#type == "broken-link").unwrap();

        assert_eq!(broken.page, "attention.md");
        assert_eq!(broken.broken_target.as_deref(), Some("transfomer"));
        assert_eq!(broken.suggested_target.as_deref(), Some("transformer.md"));
    }

    #[test]
    fn structural_lint_suggests_related_pages_for_orphan_and_no_outlinks() {
        let dir = temp_wiki_dir("orphan-suggestions");
        write_page(&dir, "rag.md", "# RAG\nRetrieval augmented generation uses vector search.");
        write_page(&dir, "vector-search.md", "# Vector Search\nVector search retrieval finds related chunks.");

        let results = run_structural_lint(dir.to_str().unwrap());
        let no_outlinks = results.iter().find(|r| r.r#type == "no-outlinks" && r.page == "rag.md").unwrap();
        let orphan = results.iter().find(|r| r.r#type == "orphan" && r.page == "rag.md").unwrap();

        assert_eq!(no_outlinks.suggested_target.as_deref(), Some("vector-search.md"));
        assert_eq!(orphan.suggested_source.as_deref(), Some("vector-search.md"));
    }

    #[test]
    fn structural_lint_does_not_suggest_when_no_related_page_exists() {
        let dir = temp_wiki_dir("no-suggestion");
        write_page(&dir, "alpha.md", "# Alpha\nAardvark apricot.");
        write_page(&dir, "beta.md", "# Beta\nZeppelin zircon.");

        let results = run_structural_lint(dir.to_str().unwrap());
        let orphan = results.iter().find(|r| r.r#type == "orphan" && r.page == "alpha.md").unwrap();

        assert!(orphan.suggested_source.is_none());
        assert!(orphan.suggested_target.is_none());
    }

    #[test]
    fn structural_lint_does_not_suggest_same_folder_pages_without_shared_terms() {
        let dir = temp_wiki_dir("same-folder");
        write_page(&dir, "concepts/alpha.md", "# Alpha\nAardvark apricot.");
        write_page(&dir, "concepts/beta.md", "# Beta\nZeppelin zircon.");

        let results = run_structural_lint(dir.to_str().unwrap());
        let orphan = results
            .iter()
            .find(|r| r.r#type == "orphan" && r.page == "concepts/alpha.md")
            .unwrap();

        assert!(orphan.suggested_source.is_none());
    }

    #[test]
    fn structural_lint_does_not_suggest_short_unrelated_typo_targets() {
        let dir = temp_wiki_dir("short-typo");
        write_page(&dir, "bat.md", "# Bat\nFlying mammal.");
        write_page(&dir, "note.md", "# Note\nSee [[cat]].");

        let results = run_structural_lint(dir.to_str().unwrap());
        let broken = results
            .iter()
            .find(|r| r.r#type == "broken-link" && r.broken_target.as_deref() == Some("cat"));

        assert!(broken.unwrap().suggested_target.is_none());
    }

    #[test]
    fn structural_lint_breaks_related_page_ties_by_sorted_path_order() {
        // candidate-a.md and candidate-b.md have identical titles/bodies, so
        // they score identically as a suggested related page for source.md.
        // Suggestion tie-breaking is "first candidate seen wins" (strict `>`
        // in suggest_related_page), so the winner depends entirely on the
        // order `pages` was built in. If run_structural_lint ever stops
        // sorting the WalkDir entries before building `pages`, this becomes
        // flaky (filesystem-order-dependent) instead of reliably picking
        // candidate-a (which sorts first alphabetically).
        let dir = temp_wiki_dir("tie-break");
        write_page(&dir, "candidate-a.md", "# Widget\nWidget gadget contraption device.");
        write_page(&dir, "candidate-b.md", "# Widget\nWidget gadget contraption device.");
        write_page(&dir, "source.md", "# Source\nWidget gadget contraption device links.");

        let results = run_structural_lint(dir.to_str().unwrap());
        let orphan = results
            .iter()
            .find(|r| r.r#type == "orphan" && r.page == "source.md")
            .unwrap();

        assert_eq!(orphan.suggested_source.as_deref(), Some("candidate-a.md"));
    }

    #[test]
    fn structural_lint_returns_empty_when_wiki_dir_is_missing() {
        let dir = std::env::temp_dir().join(format!(
            "llm-wiki-lint-test-missing-wiki-{}",
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap(); // project dir exists, but no wiki/ subdir

        let results = run_structural_lint(dir.to_str().unwrap());

        assert!(results.is_empty());
    }
}
