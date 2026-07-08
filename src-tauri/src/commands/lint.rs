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
}
