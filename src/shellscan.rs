use std::collections::{HashMap, VecDeque};

pub const INPUT_CAP: usize = 1024 * 1024;

#[derive(Default)]
struct Scanner {
    segments: Vec<String>,
    cur: String,
    pending: VecDeque<(String, bool)>,
}

impl Scanner {
    fn flush(&mut self) {
        self.segments.push(std::mem::take(&mut self.cur));
    }
}

fn heredoc_at(chars: &[char], at: usize) -> Option<(String, bool, usize)> {
    let mut j = at + 2;
    let strip_tabs = chars.get(j) == Some(&'-');
    if strip_tabs {
        j += 1;
    }
    while matches!(chars.get(j), Some(' ' | '\t')) {
        j += 1;
    }
    let quote = chars.get(j).copied().filter(|c| matches!(c, '\'' | '"'));
    if quote.is_some() {
        j += 1;
    }
    let start = j;
    while chars
        .get(j)
        .is_some_and(|c| c.is_alphanumeric() || *c == '_')
    {
        j += 1;
    }
    let delim: String = chars.get(start..j)?.iter().collect();
    if quote.is_some() && chars.get(j).copied() == quote {
        j += 1;
    }
    (!delim.is_empty()).then_some((delim, strip_tabs, j))
}

fn skip_bodies(chars: &[char], mut i: usize, pending: &mut VecDeque<(String, bool)>) -> usize {
    while let Some((delim, strip_tabs)) = pending.pop_front() {
        while i < chars.len() {
            let end = chars.iter().skip(i).position(|c| *c == '\n').map(|p| p + i);
            let line: String = chars
                .get(i..end.unwrap_or(chars.len()))
                .unwrap_or_default()
                .iter()
                .collect();
            let test = if strip_tabs {
                line.trim_start_matches('\t')
            } else {
                &line
            };
            i = end.map_or(chars.len(), |e| e + 1);
            if test == delim || end.is_none() {
                break;
            }
        }
    }
    i
}

fn starts(chars: &[char], i: usize, pat: &str) -> bool {
    pat.chars()
        .enumerate()
        .all(|(k, p)| chars.get(i + k) == Some(&p))
}

fn quoted(chars: &[char], i: usize, s: &mut Scanner, close: char) -> usize {
    let mut i = i;
    while let Some(&c) = chars.get(i) {
        if close == '"'
            && c == '\\'
            && let Some(&n) = chars.get(i + 1)
        {
            s.cur.push(c);
            s.cur.push(n);
            i += 2;
            continue;
        }
        s.cur.push(c);
        i += 1;
        if c == close {
            break;
        }
    }
    i
}

pub fn segments(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().take(INPUT_CAP).collect();
    let mut s = Scanner::default();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        i = step(&chars, i, c, &mut s);
    }
    s.flush();
    s.segments
}

fn step(chars: &[char], i: usize, c: char, s: &mut Scanner) -> usize {
    match c {
        '\'' | '"' => {
            s.cur.push(c);
            quoted(chars, i + 1, s, c)
        }
        '\\' if i + 1 < chars.len() => {
            s.cur.push(c);
            s.cur.extend(chars.get(i + 1));
            i + 2
        }
        '#' => chars
            .iter()
            .skip(i)
            .position(|x| *x == '\n')
            .map_or(chars.len(), |p| p + i),
        '<' if starts(chars, i, "<<<") => i + 3,
        '<' if starts(chars, i, "<<") => {
            if let Some((delim, tabs, next)) = heredoc_at(chars, i) {
                s.pending.push_back((delim, tabs));
                next
            } else {
                s.cur.push(c);
                i + 1
            }
        }
        '\n' => {
            s.cur.push(c);
            s.flush();
            skip_bodies(chars, i + 1, &mut s.pending)
        }
        '&' | '|' if chars.get(i + 1) == Some(&c) => {
            s.flush();
            i + 2
        }
        ';' | '|' | '&' => {
            s.flush();
            i + 1
        }
        _ => {
            s.cur.push(c);
            i + 1
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Q {
    None,
    Single,
    Double,
}

pub fn words(segment: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut has_word = false;
    let mut q = Q::None;
    let mut it = segment.chars().peekable();
    while let Some(c) = it.next() {
        match (q, c) {
            (Q::Single, '\'') | (Q::Double, '"') => q = Q::None,
            (Q::Double, '\\') => match it.peek() {
                Some(&n) if matches!(n, '\\' | '"' | '$' | '`' | '\n') => {
                    word.push(n);
                    it.next();
                }
                _ => word.push(c),
            },
            (Q::Single | Q::Double, _) => word.push(c),
            (Q::None, '\'') => (q, has_word) = (Q::Single, true),
            (Q::None, '"') => (q, has_word) = (Q::Double, true),
            (Q::None, '\\') => {
                if let Some(n) = it.next()
                    && n != '\n'
                {
                    word.push(n);
                    has_word = true;
                }
            }
            (Q::None, c) if c.is_whitespace() => {
                if has_word {
                    out.push(std::mem::take(&mut word));
                    has_word = false;
                }
            }
            (Q::None, _) => {
                word.push(c);
                has_word = true;
            }
        }
    }
    if q != Q::None {
        return None;
    }
    if has_word {
        out.push(word);
    }
    Some(out)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    Cwd,
    Dir(String),
}

fn expand(word: &str, vars: &HashMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = word;
    while let Some((before, after)) = rest.split_once('$') {
        out.push_str(before);
        let braced = after.strip_prefix('{').and_then(|a| a.split_once('}'));
        let (name, tail) = braced.unwrap_or_else(|| {
            let end = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            after.split_at(end)
        });
        let value = vars.get(name).cloned().or_else(|| std::env::var(name).ok());
        out.push_str(&value.unwrap_or_else(|| format!("${name}")));
        rest = tail;
    }
    out.push_str(rest);
    out
}

fn assignment(word: &str) -> Option<(&str, &str)> {
    let (name, value) = word.split_once('=')?;
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    valid.then_some((name, value))
}

fn note_assignments(words: &[String], vars: &mut HashMap<String, String>) {
    let exported = words.first().is_some_and(|w| w == "export");
    for word in words.iter().skip(usize::from(exported)) {
        let Some((name, value)) = assignment(word) else {
            return;
        };
        let value = expand(value, vars);
        vars.insert(name.to_string(), value);
    }
}

fn follow(from: Option<String>, dir: &str) -> String {
    match from {
        Some(base) if !dir.starts_with(['/', '~']) => format!("{base}/{dir}"),
        _ => dir.to_string(),
    }
}

pub fn ddev_target(text: &str) -> Option<Target> {
    let mut cwd_override: Option<String> = None;
    let mut vars: HashMap<String, String> = HashMap::new();
    for seg in segments(text) {
        let Some(w) = words(&seg).filter(|w| !w.is_empty()) else {
            continue;
        };
        note_assignments(&w, &mut vars);
        let first = w.first().map(String::as_str);
        if first == Some("cd") {
            if let Some(dir) = w.get(1) {
                cwd_override = Some(follow(cwd_override, &expand(dir, &vars)));
            }
            continue;
        }
        if first != Some("ddev") {
            continue;
        }
        let (flag_dir, rest) = split_dir_flag(w.get(1..).unwrap_or_default());
        if rest
            .iter()
            .any(|x| matches!(x.as_str(), "start" | "restart" | "config"))
        {
            let dir = match flag_dir {
                Some(d) => Some(follow(cwd_override, &expand(&d, &vars))),
                None => cwd_override,
            };
            return Some(dir.map_or(Target::Cwd, Target::Dir));
        }
    }
    None
}

fn split_dir_flag(words: &[String]) -> (Option<String>, Vec<String>) {
    let mut flag_dir = None;
    let mut rest = Vec::new();
    let mut i = 0;
    while let Some(w) = words.get(i) {
        if matches!(w.as_str(), "-d" | "--directory") {
            if let Some(d) = words.get(i + 1) {
                flag_dir = Some(d.clone());
            }
            i += 2;
            continue;
        }
        rest.push(w.clone());
        i += 1;
    }
    (flag_dir, rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hit(s: &str) -> bool {
        ddev_target(s).is_some()
    }

    #[test]
    fn gating() {
        assert!(hit("ddev start"));
        assert!(hit("cd /tmp && ddev restart"));
        assert!(!hit("ddev describe"));
        assert!(!hit("git commit -m \"improve ddev -d parsing\""));
        assert!(!hit("echo 'run ddev start now'"));
        assert!(!hit("echo \"before && ddev start after\""));
        assert!(!hit("cat > f <<'EOF'\nddev start\nEOF\necho ok"));
        assert!(hit("cat > f <<'EOF'\nddev start\nEOF\ncd /x && ddev start"));
        assert!(!hit("# ddev start"));
    }

    #[test]
    fn resolves_dir() {
        assert_eq!(
            ddev_target("cd a && ddev start"),
            Some(Target::Dir("a".into()))
        );
        assert_eq!(
            ddev_target("cd a && ddev -d b start"),
            Some(Target::Dir("a/b".into()))
        );
        assert_eq!(
            ddev_target("S=/x/y; cd $S/repo && git pull && cd ../wt && ddev start"),
            Some(Target::Dir("/x/y/repo/../wt".into()))
        );
        assert_eq!(
            ddev_target("export A=/x B=\"$A/b\" && cd \"${B}\" && ddev start"),
            Some(Target::Dir("/x/b".into()))
        );
        assert_eq!(
            ddev_target("cd /x; cd $LT_NOT_SET_ANYWHERE && ddev start"),
            Some(Target::Dir("/x/$LT_NOT_SET_ANYWHERE".into()))
        );
        assert_eq!(
            ddev_target("cd \"a b\" && ddev start"),
            Some(Target::Dir("a b".into()))
        );
        assert_eq!(ddev_target("ddev start"), Some(Target::Cwd));
        assert_eq!(
            ddev_target("cat <<-EOF\n\tddev start\n\tEOF\ncd z; ddev config"),
            Some(Target::Dir("z".into()))
        );
    }

    #[test]
    fn unbalanced_quote_is_no_match() {
        assert!(!hit("ddev start 'oops"));
    }
}
