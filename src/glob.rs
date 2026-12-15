pub fn matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut mark) = (None, 0usize);
    let limit = t
        .len()
        .saturating_add(1)
        .saturating_mul(p.len().saturating_add(1));
    for _ in 0..limit {
        if ti >= t.len() {
            break;
        }
        let pc = p.get(pi).copied();
        let tc = t.get(ti).copied();
        if pc.is_some() && (pc == Some('?') || pc == tc) {
            pi += 1;
            ti += 1;
        } else if pc == Some('*') {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    ti >= t.len() && p.get(pi..).unwrap_or_default().iter().all(|c| *c == '*')
}

#[cfg(test)]
mod tests {
    use super::matches;

    #[test]
    fn glob_matches() {
        assert!(matches("order*", "order"));
        assert!(matches("order*", "order_line_item"));
        assert!(!matches("order*", "product"));
        assert!(matches("*_log", "integration_log"));
        assert!(matches("cart", "cart"));
        assert!(!matches("cart", "cart_item"));
        assert!(matches("a?c", "abc"));
        assert!(matches("*a*b*", "xxaxxbxx"));
    }
}
