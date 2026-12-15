use std::io::Write;

const PREFIX: &str = "lazy-tree";

pub fn quiet() -> bool {
    ["LAZY_TREE_QUIET", "WTO_QUIET"]
        .iter()
        .any(|k| std::env::var(k).is_ok_and(|v| v == "1"))
}

pub fn log(msg: &str) {
    if quiet() {
        return;
    }
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{PREFIX}: {msg}");
}

pub fn warn(msg: &str) {
    let mut err = std::io::stderr().lock();
    let _ = writeln!(err, "{PREFIX}: {msg}");
}

pub fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
}

pub fn say_raw(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
}

pub fn row(fields: &[&str]) {
    say(&fields.join("\t"));
}
