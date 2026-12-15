#!/usr/bin/env bash
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
dir="${1:-$root/src}"

files=()
while IFS= read -r -d '' file; do
  files+=("$file")
done < <(find "$dir" -name '*.rs' -type f -print0)

if [ "${#files[@]}" -eq 0 ]; then
  exit 0
fi

perl -0777 -ne '
  my $src = $_;
  my $keep_lines = sub { my $s = shift; my $n = () = $s =~ /\n/g; return q{""} . ("\n" x $n); };
  $src =~ s{(b?r(\#*)".*?"\2|b?"(?:\\.|[^"\\])*"|b?\x27(?:\\u\{[0-9a-fA-F]+\}|\\.|[^\\\x27\n])\x27)}{$keep_lines->($1)}gse;
  my $line = 1;
  for my $text (split /\n/, $src, -1) {
    if ($text =~ m{//|/\*}) {
      print "$ARGV:$line: $text\n";
      $found = 1;
    }
    $line++;
  }
  END { exit($found ? 1 : 0) }
' "${files[@]}" && exit 0

echo "Comments are not allowed in Rust code; see docs/code-rules.md." >&2
exit 1
