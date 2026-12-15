#!/usr/bin/env python3
"""resolve_ddev_target.py — does a raw shell command genuinely invoke
`ddev start` / `ddev restart` / `ddev config`, and if so, which directory
does it target?

Reads the command text on stdin. Prints one line and exits 0 when the
command targets ddev: an empty line ("no cd/-d found, use the caller's own
cwd") or a raw, still-quoted-as-written path token (the caller unquotes and
resolves it, e.g. with wto_abs). Exits 1 with no output when the command
does not target ddev.

Why this exists, not another regex: the previous implementation split the
command on `&&`/`;`/`|`/newline and did a per-line/per-segment word check,
with NO awareness of quoting or heredocs. Text that merely *mentions* those
words — a commit message, a doc's code sample, a heredoc body writing a
markdown file — could still land on a line whose first word coincidentally
read "ddev", or contain a `cd <path>` pattern the resolver's own separate
regex would extract as if it were a real command. Observed in the wild:
drafting a PR body through a `cat > file <<'EOF' ... EOF` heredoc that
included the prose "a `cd <path> && ddev start` command actually targets"
tripped the hook and blocked the (unrelated) file-writing command.

The only way to stop matching text that isn't really a command is to know
what IS quoted/heredoc text and exclude it before ever looking at words.
That is what this scanner does, in one pass: strip heredoc bodies (which
bash never re-parses as commands), track single/double quoting so `&&`
etc. inside a string is not treated as a command separator, then split the
remainder into real command segments and word-check only those.

Deliberately NOT handled (documented limitations, not bugs):
  - Variable/command-substitution expansion (`$VAR`, `$(...)`) — words are
    compared literally, same as bash would see them before expansion. A
    `cd "$SOME_VAR"` resolves to the literal string "$SOME_VAR"; the caller
    already tolerates that (it just won't exist as a directory and the
    caller falls back).
  - `<<<` here-strings are correctly left alone (no body to skip — the
    following word is an ordinary, normally-scanned word).
  - Arithmetic `<<` (bit-shift, e.g. `$(( x << 2 ))`) is not disambiguated
    from a heredoc operator. Astronomically unlikely in this project's
    commands; worst case is under-detection (safe direction — see below).
  - A truly pathological/unbalanced input degrades to "not targeting ddev"
    rather than raising, or to treating the rest of the string as heredoc
    body (skipped). Both are the safe failure direction for a tool whose
    job is "prepare things before a real ddev command runs, but never
    spuriously block an unrelated one": under-detecting a ddev call in
    contorted input just misses an optimization; over-detecting one in
    plain prose blocks a real, unrelated command outright, which is the
    class of bug this file exists to remove.
"""
import shlex
import sys


def strip_quotes_and_heredocs_into_segments(text):
    """Split TEXT into real command segments, at unquoted, non-heredoc-body
    occurrences of `;`, `&`, `&&`, `|`, `||`, or newline. Returns a list of
    raw (still possibly containing backslash escapes and quotes) segment
    strings, each safe to hand to shlex.split() on its own.
    """
    segments = []
    cur = []
    i, n = 0, len(text)
    in_single = False
    in_double = False
    pending_heredocs = []  # queue of (delimiter, strip_leading_tabs)

    def flush():
        segments.append("".join(cur))
        cur.clear()

    while i < n:
        c = text[i]

        if in_single:
            cur.append(c)
            if c == "'":
                in_single = False
            i += 1
            continue

        if in_double:
            if c == "\\" and i + 1 < n:
                cur.append(c)
                cur.append(text[i + 1])
                i += 2
                continue
            cur.append(c)
            if c == '"':
                in_double = False
            i += 1
            continue

        # Not inside any quote.
        if c == "'":
            in_single = True
            cur.append(c)
            i += 1
            continue
        if c == '"':
            in_double = True
            cur.append(c)
            i += 1
            continue
        if c == "\\" and i + 1 < n:
            cur.append(c)
            cur.append(text[i + 1])
            i += 2
            continue
        if c == "#":
            # Unquoted # starts a comment to end of line. Bash only treats
            # it as a comment at a word boundary; treating every unquoted #
            # as one is a safe over-approximation here (a real `ddev start`
            # is never preceded by a bare # on the same word).
            while i < n and text[i] != "\n":
                i += 1
            continue

        # Here-string: no body follows on later lines, leave the next word
        # (whatever it is) to be scanned normally.
        if text.startswith("<<<", i):
            i += 3
            continue

        # Heredoc: `<<` or `<<-`, then optional whitespace, then an
        # optionally quoted delimiter word. Queue it; its body starts right
        # after the newline that ends THIS line.
        if text.startswith("<<", i):
            j = i + 2
            strip_tabs = False
            if j < n and text[j] == "-":
                strip_tabs = True
                j += 1
            while j < n and text[j] in " \t":
                j += 1
            quote = None
            if j < n and text[j] in ("'", '"'):
                quote = text[j]
                j += 1
            start = j
            while j < n and (text[j].isalnum() or text[j] == "_"):
                j += 1
            delim = text[start:j]
            if quote and j < n and text[j] == quote:
                j += 1
            if delim:
                pending_heredocs.append((delim, strip_tabs))
                i = j
                continue
            # No parseable delimiter — treat `<<` as ordinary characters
            # rather than guessing; fall through to normal handling below.

        if c == "\n":
            cur.append(c)
            i += 1
            flush()
            # Consume any heredoc bodies queued by this line, in order,
            # before resuming normal scanning on the line after.
            while pending_heredocs:
                delim, strip_tabs = pending_heredocs.pop(0)
                while i < n:
                    j = text.find("\n", i)
                    line = text[i:j] if j != -1 else text[i:]
                    test = line.lstrip("\t") if strip_tabs else line
                    i = (j + 1) if j != -1 else n
                    if test == delim:
                        break
                    if j == -1:
                        break
            continue

        if text.startswith("&&", i) or text.startswith("||", i):
            flush()
            i += 2
            continue
        if c in ";|&":
            flush()
            i += 1
            continue

        cur.append(c)
        i += 1

    flush()
    return segments


def segment_words(segment):
    """Quote-aware tokenize one already-isolated segment. Returns [] for an
    empty/whitespace-only segment or one shlex can't parse (e.g. a stray
    unmatched quote left over from an edge case the scanner didn't fully
    resolve) — both are the safe "doesn't match" outcome for this segment.
    """
    try:
        return shlex.split(segment, posix=True)
    except ValueError:
        return []


def find_ddev_target(text):
    """Returns (True, raw_path_or_None) if TEXT contains a genuine
    `ddev start|restart|config` invocation, else (False, None).
    raw_path is the value of `-d`/`--directory` on that invocation if
    present, else the argument of the last `cd` segment seen before it
    (tracked in order across the whole command), else None.
    """
    cwd_override = None
    for segment in strip_quotes_and_heredocs_into_segments(text):
        words = segment_words(segment)
        if not words:
            continue

        if words[0] == "cd" and len(words) > 1:
            cwd_override = words[1]
            continue

        if words[0] != "ddev":
            continue

        flag_dir = None
        rest = []
        i = 1
        while i < len(words):
            w = words[i]
            if w in ("-d", "--directory"):
                if i + 1 < len(words):
                    flag_dir = words[i + 1]
                i += 2
                continue
            rest.append(w)
            i += 1

        if any(w in ("start", "restart", "config") for w in rest):
            return True, (flag_dir if flag_dir is not None else cwd_override)

    return False, None


def main():
    text = sys.stdin.read()
    targets, path = find_ddev_target(text)
    if not targets:
        sys.exit(1)
    print(path if path is not None else "")
    sys.exit(0)


if __name__ == "__main__":
    main()
