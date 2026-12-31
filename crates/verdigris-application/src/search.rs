//! Workspace text search and fuzzy matching for Quick Open / Command Palette.

use std::path::{Path, PathBuf};

use std::ops::Range;

use verdigris_domain::{Document, DomainError, Edit, Transaction};

use crate::files::{FileError, FileSystem, open, save, workspace_files};

/// Files a search looks at at most; see `workspace_files`.
pub const MAX_FILES: usize = 20_000;

/// One matching line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchHit {
    pub path: PathBuf,
    /// 0-based line and char column of the match start.
    pub line: usize,
    pub col: usize,
    /// The line without leading/trailing whitespace, cut to a readable length.
    pub text: String,
    /// Where the match sits inside `text`, in chars, for highlighting.
    pub preview_col: usize,
    pub len: usize,
}

/// Search over the workspace with the find options (case-insensitive plain
/// text by default, as VS Code). Binary and non-UTF-8 files are skipped; stops
/// after `max_hits`. An invalid regex finds nothing. Only files `filter`
/// allows (files to include / exclude) are read.
// LIMIT: one hit per line (the first match), and a regex never spans lines.
pub fn search(
    fs: &impl FileSystem,
    root: &Path,
    query: &str,
    opts: FindOptions,
    filter: &crate::PathFilter,
    max_hits: usize,
) -> Result<Vec<SearchHit>, FileError> {
    let mut hits = Vec::new();
    let matcher = Matcher::new(query, opts);
    if query.is_empty() || !matcher.is_valid() {
        return Ok(hits);
    }
    for path in workspace_files(fs, root, MAX_FILES)? {
        if !filter.allows(path.strip_prefix(root).unwrap_or(&path)) {
            continue;
        }
        let Ok(bytes) = fs.read(&path) else { continue };
        if bytes.iter().take(8192).any(|&b| b == 0) {
            continue; // binary
        }
        let Ok(text) = std::str::from_utf8(bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes))
        else {
            continue;
        };
        for (line_no, line) in text.lines().enumerate() {
            let Some(found) = matcher.find(line).into_iter().next() else {
                continue;
            };
            let leading = line.chars().take_while(|c| c.is_whitespace()).count();
            hits.push(SearchHit {
                path: path.clone(),
                line: line_no,
                col: found.start,
                text: line.trim().chars().take(200).collect(),
                preview_col: found.start.saturating_sub(leading),
                len: found.len(),
            });
            if hits.len() >= max_hits {
                return Ok(hits);
            }
        }
    }
    Ok(hits)
}

/// Replace every match in a document as one undoable edit; returns how many.
/// In regex mode each replacement expands the match's captures.
pub fn replace_in_document(
    doc: &mut Document,
    query: &str,
    opts: FindOptions,
    replacement: &str,
) -> Result<usize, DomainError> {
    let matcher = Matcher::new(query, opts);
    let found = matcher.find(&doc.buffer().to_string());
    let mut edits = Vec::with_capacity(found.len());
    for r in &found {
        let matched = doc.buffer().slice(r.clone())?;
        edits.push(Edit::replace(
            r.clone(),
            matcher.replacement(&matched, replacement),
        ));
    }
    doc.apply(Transaction::new(edits)?)?;
    Ok(found.len())
}

/// Replace in a file that isn't open: read, replace, save atomically (BOM and
/// line endings kept). Files without matches are not rewritten.
pub fn replace_in_file(
    fs: &impl FileSystem,
    path: &Path,
    query: &str,
    opts: FindOptions,
    replacement: &str,
) -> Result<usize, FileError> {
    let mut doc = open(fs, path)?;
    let n = replace_in_document(&mut doc, query, opts, replacement).map_err(|source| {
        FileError::Decode {
            path: path.into(),
            source,
        }
    })?;
    if n > 0 {
        save(fs, path, &doc)?;
    }
    Ok(n)
}

fn find(haystack: &str, needle: &str) -> Option<usize> {
    if !needle.is_ascii() {
        return haystack.find(needle);
    }
    let (h, n) = (haystack.as_bytes(), needle.as_bytes());
    // Matches can only start at ASCII bytes (needle is ASCII), so `i` is a char boundary.
    h.windows(n.len()).position(|w| w.eq_ignore_ascii_case(n))
}

/// The find widget's toggles (VS Code's Alt+C, Alt+W and Alt+R).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub match_case: bool,
    pub whole_word: bool,
    /// The query is a regular expression (the `regex` crate's syntax, ADR-0014).
    pub regex: bool,
}

/// The query as a regex, with the options applied; `None` if it doesn't compile.
fn compile(query: &str, opts: FindOptions) -> Option<regex::Regex> {
    let pattern = if opts.whole_word {
        format!(r"\b(?:{query})\b")
    } else {
        query.to_string()
    };
    regex::RegexBuilder::new(&pattern)
        .case_insensitive(!opts.match_case)
        .multi_line(true)
        .size_limit(1 << 22)
        .build()
        .ok()
}

/// A query with its options, compiled once and run over many texts (every
/// line of every file, in a workspace search).
pub struct Matcher {
    query: String,
    opts: FindOptions,
    /// The compiled regex in regex mode; `None` there means it doesn't compile.
    re: Option<regex::Regex>,
}

impl Matcher {
    pub fn new(query: &str, opts: FindOptions) -> Self {
        Self {
            query: query.to_string(),
            opts,
            re: if opts.regex {
                compile(query, opts)
            } else {
                None
            },
        }
    }

    /// False for a regex that doesn't compile.
    pub fn is_valid(&self) -> bool {
        !self.opts.regex || self.re.is_some()
    }

    /// Every match in `text`, as char ranges (non-empty, not overlapping).
    pub fn find(&self, text: &str) -> Vec<Range<usize>> {
        match &self.re {
            Some(re) => regex_matches(re, text),
            None if self.opts.regex => Vec::new(),
            None => plain_matches(text, &self.query, self.opts),
        }
    }

    /// What replaces `matched` (one match): the replacement as typed, or in
    /// regex mode with `$0`, `$1`, `${name}`, `\\n` and `\\t` expanded.
    // LIMIT: the match is expanded on its own, so `^`/`$` and `\\b` in the query
    // see it without its surroundings; captures are what VS Code users rely on.
    pub fn replacement(&self, matched: &str, replacement: &str) -> String {
        let Some(caps) = self.re.as_ref().and_then(|re| re.captures(matched)) else {
            return replacement.to_string();
        };
        let template = replacement.replace("\\n", "\n").replace("\\t", "\t");
        let mut out = String::new();
        caps.expand(&template, &mut out);
        out
    }
}

/// Every non-empty regex match in `text`, as char ranges.
fn regex_matches(re: &regex::Regex, text: &str) -> Vec<Range<usize>> {
    let (mut byte, mut ch) = (0, 0);
    re.find_iter(text)
        .filter(|m| !m.is_empty())
        .map(|m| {
            ch += text[byte..m.start()].chars().count();
            let len = m.as_str().chars().count();
            byte = m.start();
            ch..ch + len
        })
        .collect()
}

/// Replace's Preserve Case: the replacement in the match's casing, as VS
/// Code does: all upper, all lower, or with its first letter capitalized.
pub fn preserve_case(matched: &str, replacement: &str) -> String {
    let letters: Vec<char> = matched.chars().filter(|c| c.is_alphabetic()).collect();
    let Some(&first) = letters.first() else {
        return replacement.to_string();
    };
    if letters.len() > 1 && letters.iter().all(|c| c.is_uppercase()) {
        return replacement.to_uppercase();
    }
    if letters.iter().all(|c| c.is_lowercase()) {
        return replacement.to_lowercase();
    }
    if first.is_uppercase() {
        let mut chars = replacement.chars();
        return match chars.next() {
            Some(c) => c.to_uppercase().chain(chars).collect(),
            None => String::new(),
        };
    }
    replacement.to_string()
}

/// What replaces `matched` (one match of `query`); see [`Matcher::replacement`].
pub fn expand_replacement(
    matched: &str,
    query: &str,
    opts: FindOptions,
    replacement: &str,
) -> String {
    Matcher::new(query, opts).replacement(matched, replacement)
}

/// Every match of `query` in the document, as char ranges, for the find widget.
// LIMIT: in plain text, ignoring case folds ASCII only, as `search` does (regex folds Unicode).
pub fn find_in_document(doc: &Document, query: &str, opts: FindOptions) -> Vec<Range<usize>> {
    find_in_text(&doc.buffer().to_string(), query, opts)
}

/// Every match of `query` in `text`, as char ranges within it.
pub fn find_in_text(text: &str, query: &str, opts: FindOptions) -> Vec<Range<usize>> {
    Matcher::new(query, opts).find(text)
}

/// Plain-text matches, ignoring ASCII case unless `match_case`.
fn plain_matches(text: &str, query: &str, opts: FindOptions) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    if query.is_empty() {
        return out;
    }
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let (mut byte, mut ch, mut from) = (0, 0, 0);
    while let Some(i) = if opts.match_case {
        text[from..].find(query)
    } else {
        find(&text[from..], query)
    } {
        let (start, end) = (from + i, from + i + query.len());
        let cut = opts.whole_word
            && (text[..start].chars().next_back().is_some_and(is_word)
                || text[end..].chars().next().is_some_and(is_word));
        if cut {
            from = start + text[start..].chars().next().map_or(1, char::len_utf8);
            continue;
        }
        ch += text[byte..start].chars().count();
        let len = text[start..end].chars().count();
        out.push(ch..ch + len);
        ch += len;
        (byte, from) = (end, end);
    }
    out
}

/// Replace the given matches as one undoable edit (the find widget's Replace All).
pub fn replace_matches(
    doc: &mut Document,
    matches: &[Range<usize>],
    replacement: &str,
) -> Result<(), DomainError> {
    let edits = matches
        .iter()
        .map(|r| Edit::replace(r.clone(), replacement))
        .collect();
    doc.apply(Transaction::new(edits)?)
}

/// Subsequence match, case-insensitive: every query char appears in order.
/// Returns a score (higher is better) and the matched char positions for
/// highlighting. Rewards consecutive runs and matches at word starts.
// LIMIT: greedy first-occurrence matching, not the optimal alignment VS Code finds.
pub fn fuzzy_match(query: &str, candidate: &str) -> Option<(i32, Vec<usize>)> {
    let chars: Vec<char> = candidate.chars().collect();
    let mut positions = Vec::new();
    let mut score = 0;
    let mut from = 0;
    for q in query.chars().filter(|c| !c.is_whitespace()) {
        let q = q.to_lowercase().next().unwrap_or(q);
        let i = (from..chars.len()).find(|&i| chars[i].to_lowercase().next() == Some(q))?;
        score += 1;
        if positions.last() == Some(&(i.wrapping_sub(1))) {
            score += 5; // consecutive
        }
        let prev = i.checked_sub(1).map(|p| chars[p]);
        let word_start = match prev {
            None => true,
            Some(p) => {
                matches!(p, '/' | '\\' | '_' | '-' | '.' | ' ' | ':')
                    || (p.is_lowercase() && chars[i].is_uppercase())
            }
        };
        if word_start {
            score += 8;
        }
        score -= (i - from).min(5) as i32; // gaps cost a little
        positions.push(i);
        from = i + 1;
    }
    Some((score, positions))
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::io;

    use super::*;
    use crate::DirEntry;

    #[test]
    fn regex_find_with_options_and_captures() {
        let opts = |match_case, whole_word| FindOptions {
            match_case,
            whole_word,
            regex: true,
        };
        let one = |r: Range<usize>| vec![r];
        // Char offsets past multi-byte text; case folds Unicode.
        let text = "añ Foo1 foo22\nfoo";
        assert_eq!(
            find_in_text(text, r"foo\d+", opts(false, false)),
            [3..7, 8..13]
        );
        assert_eq!(find_in_text(text, r"foo\d+", opts(true, false)), one(8..13));
        assert_eq!(
            find_in_text(text, r"^foo", opts(false, false)),
            one(14..17),
            "per line"
        );
        assert_eq!(
            find_in_text(text, "fo", opts(false, true)),
            Vec::<Range<usize>>::new()
        );
        assert_eq!(find_in_text("ÁÉ", "áé", opts(false, false)), one(0..2));
        // Invalid patterns and empty matches find nothing.
        assert!(find_in_text(text, "(", opts(false, false)).is_empty());
        assert!(find_in_text(text, "x*", opts(false, false)).is_empty());
        // Replacements expand captures, \n and \t; plain mode keeps the text.
        let o = opts(true, false);
        assert_eq!(
            expand_replacement("foo22", r"(\w+?)(\d+)", o, "${2}_$1"),
            "22_foo"
        );
        assert_eq!(
            expand_replacement("ab", "(a)(b)", o, r"$2\n$1\t$0"),
            "b\na\tab"
        );
        let plain = FindOptions::default();
        assert_eq!(expand_replacement("ab", "(a)", plain, "$1"), "$1");
    }

    #[test]
    fn preserve_case_follows_the_match() {
        assert_eq!(preserve_case("foo", "barBaz"), "barbaz");
        assert_eq!(preserve_case("FOO", "barBaz"), "BARBAZ");
        assert_eq!(preserve_case("Foo", "barBaz"), "BarBaz");
        assert_eq!(preserve_case("F", "bar"), "Bar", "one capital: capitalized");
        assert_eq!(preserve_case("fOO", "bar"), "bar", "mixed: as typed");
        assert_eq!(preserve_case("123", "Bar"), "Bar", "no letters: as typed");
        assert_eq!(preserve_case("Éa", "ünd"), "Ünd");
    }

    #[test]
    fn find_in_document_with_options() {
        let doc = Document::new("Foo foo_bar fOO añfoo");
        let find = |q, match_case, whole_word| {
            find_in_document(
                &doc,
                q,
                FindOptions {
                    match_case,
                    whole_word,
                    regex: false,
                },
            )
        };
        assert_eq!(find("foo", false, false), [0..3, 4..7, 12..15, 18..21]);
        assert_eq!(find("foo", true, false), [4..7, 18..21]);
        assert_eq!(find("foo", false, true), [0..3, 12..15]);
        assert!(find("", false, false).is_empty());
        let mut doc = Document::new("a-a-a");
        let hits = find_in_document(&doc, "a", FindOptions::default());
        replace_matches(&mut doc, &hits, "bb").unwrap();
        assert_eq!(doc.buffer().to_string(), "bb-bb-bb");
        doc.undo().unwrap();
        assert_eq!(doc.buffer().to_string(), "a-a-a");
    }

    #[derive(Default)]
    struct MemFs(RefCell<HashMap<PathBuf, Vec<u8>>>);

    impl FileSystem for MemFs {
        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            self.0
                .borrow()
                .get(path)
                .cloned()
                .ok_or_else(|| io::ErrorKind::NotFound.into())
        }
        fn write_atomic(&self, path: &Path, contents: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().insert(path.into(), contents.to_vec());
            Ok(())
        }
        fn list_dir(&self, _dir: &Path) -> io::Result<Vec<DirEntry>> {
            Ok(Vec::new())
        }
        fn walk_files(&self, _root: &Path, limit: usize) -> io::Result<Vec<PathBuf>> {
            Ok(self.0.borrow().keys().take(limit).cloned().collect())
        }
    }

    #[test]
    fn workspace_search_with_options_and_regex_replace() {
        let opts = |match_case, whole_word, regex| FindOptions {
            match_case,
            whole_word,
            regex,
        };
        let lines = |o| {
            let mut hits = search(
                &fs(),
                Path::new("."),
                "greeting",
                o,
                &crate::PathFilter::default(),
                100,
            )
            .unwrap();
            hits.sort_by(|a, b| a.path.cmp(&b.path));
            hits.iter()
                .map(|h| (h.path.display().to_string(), h.col, h.len))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            lines(opts(true, false, false)),
            [("src/b.rs".to_string(), 3, 8)]
        );
        // Regex: the first match on each line, char columns past "é".
        let hits = search(
            &fs(),
            Path::new("."),
            r"(?-i)G\w+",
            opts(false, false, true),
            &crate::PathFilter::default(),
            100,
        )
        .unwrap();
        let cols: Vec<_> = hits.iter().map(|h| (h.col, h.len)).collect();
        assert!(
            cols.contains(&(8, 8)) && cols.contains(&(18, 8)),
            "{cols:?}"
        );
        assert!(
            search(
                &fs(),
                Path::new("."),
                "(",
                opts(false, false, true),
                &crate::PathFilter::default(),
                9
            )
            .unwrap()
            .is_empty()
        );
        // Whole word: "greeting" isn't a whole word inside "greetings".
        let mut doc = Document::new("greetings greeting");
        let n = replace_in_document(&mut doc, "greeting", opts(false, true, false), "hi").unwrap();
        assert_eq!((n, doc.buffer().to_string().as_str()), (1, "greetings hi"));
        let mut doc = Document::new("a1 b2");
        replace_in_document(&mut doc, r"(\w)(\d)", opts(false, false, true), "$2$1").unwrap();
        assert_eq!(doc.buffer().to_string(), "1a 2b");
    }

    fn fs() -> MemFs {
        let fs = MemFs::default();
        for (p, text) in [
            (
                "src/a.rs",
                &b"fn main() {\n    let Greeting = \"hi\";\n}\n"[..],
            ),
            ("src/b.rs", b"// greeting: caf\xC3\xA9 GREETING\n"),
            ("img.png", b"\x89PNG\x00\x00greeting"),
            ("latin1.txt", b"greeting \xE9"),
        ] {
            fs.write_atomic(Path::new(p), text).unwrap();
        }
        fs
    }

    #[test]
    fn finds_case_insensitive_and_skips_binary_and_non_utf8() {
        let hits = search(
            &fs(),
            Path::new("."),
            "greeting",
            FindOptions::default(),
            &crate::PathFilter::default(),
            100,
        )
        .unwrap();
        let found: Vec<(String, usize, usize)> = hits
            .iter()
            .map(|h| (h.path.display().to_string(), h.line, h.col))
            .collect();
        assert_eq!(
            found,
            [("src/a.rs".into(), 1, 8), ("src/b.rs".into(), 0, 3)]
        );
        assert_eq!(hits[0].text, "let Greeting = \"hi\";");
        assert_eq!((hits[0].preview_col, hits[0].len), (4, 8)); // "Greeting" inside the trimmed text
    }

    #[test]
    fn column_counts_chars_after_non_ascii() {
        let hits = search(
            &fs(),
            Path::new("."),
            "GREETING",
            FindOptions::default(),
            &crate::PathFilter::default(),
            100,
        )
        .unwrap();
        // "// greeting: café GREETING": the first match is at col 3 either way,
        // so search for something after the é to check char (not byte) columns.
        assert_eq!(hits[1].col, 3);
        let after = search(
            &fs(),
            Path::new("."),
            "é GREE",
            FindOptions::default(),
            &crate::PathFilter::default(),
            100,
        )
        .unwrap();
        assert_eq!(after[0].col, 16);
    }

    #[test]
    fn empty_query_and_hit_limit() {
        assert!(
            search(
                &fs(),
                Path::new("."),
                "",
                FindOptions::default(),
                &crate::PathFilter::default(),
                100
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            search(
                &fs(),
                Path::new("."),
                "e",
                FindOptions::default(),
                &crate::PathFilter::default(),
                2
            )
            .unwrap()
            .len(),
            2
        );
    }

    #[test]
    fn replace_matches_what_search_finds_and_undoes_in_one_step() {
        let mut doc = Document::new("Greeting, café greeting\nGREETING");
        assert_eq!(
            replace_in_document(&mut doc, "greeting", FindOptions::default(), "hi").unwrap(),
            3
        );
        assert_eq!(doc.buffer().to_string(), "hi, café hi\nhi");
        assert!(doc.undo().unwrap());
        assert_eq!(
            doc.buffer().to_string(),
            "Greeting, café greeting\nGREETING"
        );
        assert_eq!(
            replace_in_document(&mut doc, "absent", FindOptions::default(), "x").unwrap(),
            0
        );
        assert!(!doc.undo().unwrap()); // a replace with no matches records no undo step
    }

    #[test]
    fn replace_in_file_keeps_bom_and_skips_untouched_files() {
        let fs = MemFs::default();
        fs.write_atomic(Path::new("a.txt"), b"\xEF\xBB\xBFold\r\nOLD\r\n")
            .unwrap();
        fs.write_atomic(Path::new("b.txt"), b"nothing").unwrap();
        assert_eq!(
            replace_in_file(
                &fs,
                Path::new("a.txt"),
                "old",
                FindOptions::default(),
                "new"
            )
            .unwrap(),
            2
        );
        assert_eq!(
            fs.read(Path::new("a.txt")).unwrap(),
            b"\xEF\xBB\xBFnew\r\nnew\r\n"
        );
        assert_eq!(
            replace_in_file(
                &fs,
                Path::new("b.txt"),
                "old",
                FindOptions::default(),
                "new"
            )
            .unwrap(),
            0
        );
        assert!(
            replace_in_file(
                &fs,
                Path::new("missing.txt"),
                "a",
                FindOptions::default(),
                "b"
            )
            .is_err()
        );
    }

    #[test]
    fn fuzzy_matches_subsequences_and_prefers_word_starts() {
        assert_eq!(fuzzy_match("mn", "main.rs").map(|m| m.1), Some(vec![0, 3]));
        assert!(fuzzy_match("xyz", "main.rs").is_none());
        assert!(fuzzy_match("ba", "ab").is_none()); // order matters
        let (word_start, _) = fuzzy_match("ws", "src/workspace.rs").unwrap();
        let (mid_word, _) = fuzzy_match("ws", "src/news.rs").unwrap();
        assert!(word_start > mid_word);
        // camelCase boundary counts as a word start: "ts" lands on the S of Sidebar.
        assert_eq!(
            fuzzy_match("ts", "toggleSidebar").map(|m| m.1),
            Some(vec![0, 6])
        );
        assert_eq!(fuzzy_match("", "x").map(|m| m.1), Some(vec![]));
    }
}
