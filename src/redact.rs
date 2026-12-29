//! Blanks out passwords before a line is stored or shown to an AI.

pub struct Redactor {
    /// Exact values that must never appear, such as a VM's password.
    known: Vec<String>,
}

const WORDS: &[&str] = &["password", "passwd", "pwd", "secret", "token", "apikey", "api_key", "api-key", "accesskey", "accountkey", "密码", "密碼"];

/// How well-known services begin their keys.
const PREFIXES: &[&str] = &["ghp_", "gho_", "ghs_", "ghr_", "github_pat_", "sk-ant-", "xoxb-", "xoxp-", "glpat-", "npm_", "nuget_", "AKIA"];

impl Redactor {
    pub fn new(known: Vec<String>) -> Redactor {
        Redactor { known: known.into_iter().filter(|k| k.len() >= 3).collect() }
    }

    pub fn line(&self, line: &str) -> String {
        let mut out = line.to_string();
        for k in &self.known {
            out = out.replace(k.as_str(), "***");
        }
        let lower = out.to_ascii_lowercase();
        let bytes = lower.as_bytes();
        let mut cuts: Vec<(usize, usize)> = vec![];
        for w in WORDS {
            let mut from = 0;
            while let Some(i) = lower[from..].find(w) {
                let mut at = from + i + w.len();
                from = at;
                // name = value, name: value, "name": "value"
                while at < bytes.len() && matches!(bytes[at], b' ' | b'"' | b'\'') {
                    at += 1;
                }
                if at >= bytes.len() || !matches!(bytes[at], b'=' | b':') {
                    continue;
                }
                at += 1;
                while at < bytes.len() && bytes[at] == b' ' {
                    at += 1;
                }
                let quote = bytes.get(at).copied().filter(|b| matches!(b, b'"' | b'\''));
                let start = at + usize::from(quote.is_some());
                let len = bytes[start.min(bytes.len())..]
                    .iter()
                    .position(|b| match quote {
                        Some(q) => *b == q,
                        None => matches!(b, b' ' | b';' | b',' | b'&' | b'"' | b'\''),
                    })
                    .unwrap_or(bytes.len().saturating_sub(start));
                if len > 0 {
                    cuts.push((start, start + len));
                }
            }
        }
        // scheme://user:password@host
        let mut from = 0;
        while let Some(i) = lower[from..].find("://") {
            let start = from + i + 3;
            let end = lower[start..].find(['/', ' ', '"', '\'']).map_or(lower.len(), |e| start + e);
            if let Some(at) = lower[start..end].rfind('@')
                && let Some(colon) = lower[start..start + at].find(':').filter(|c| c + 1 < at)
            {
                cuts.push((start + colon + 1, start + at));
            }
            from = start;
        }
        let token = |from: usize| lower[from..].find(|c: char| !(c.is_ascii_alphanumeric() || "-_.~+/=".contains(c))).map_or(lower.len(), |e| from + e);
        for p in PREFIXES {
            for (i, _) in out.match_indices(p) {
                let end = token(i);
                if end - i >= p.len() + 12 {
                    cuts.push((i, end));
                }
            }
        }
        for (i, _) in lower.match_indices("bearer ") {
            let start = i + "bearer ".len();
            if token(start) - start >= 12 {
                cuts.push((start, token(start)));
            }
        }
        cuts.sort();
        // Where two overlap, blank out both as one.
        let mut joined: Vec<(usize, usize)> = vec![];
        for (a, b) in cuts {
            match joined.last_mut() {
                Some(l) if a <= l.1 => l.1 = l.1.max(b),
                _ => joined.push((a, b)),
            }
        }
        let cuts = joined;
        for (a, b) in cuts.into_iter().rev() {
            if b <= out.len() && out.is_char_boundary(a) && out.is_char_boundary(b) {
                out.replace_range(a..b, "***");
            }
        }
        out
    }
}

/// The lines worth showing after a failure, instead of the whole log.
pub fn summary(log: &str) -> Vec<String> {
    const SIGNS: &[&str] = &["error", "错误", "錯誤", "fatal", "exception", "failed", "失败", "失敗"];
    let mut seen = std::collections::HashSet::new();
    let quiet = |l: &str| l.contains(" 0 error") || l.contains("0 Error(s)") || l.contains("0 个错误") || l.contains("0 個錯誤");
    // A warning may speak of an error, as NuGet's NU1900 does for every project, and would crowd out the real one.
    let warning = |l: &str| l.to_lowercase().contains(": warning");
    let mut found: Vec<&str> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !quiet(l) && !warning(l) && SIGNS.iter().any(|s| l.to_lowercase().contains(s)))
        // MSBuild prints each error twice: as it happens, and again in the summary.
        .filter(|l| seen.insert(l.to_string()))
        .collect();
    // What a compiler calls an error comes first. The sort keeps the rest in the order of the log.
    found.sort_by_key(|l| !l.to_lowercase().contains(": error"));
    let mut out: Vec<String> = found.into_iter().take(20).map(|l| l.chars().take(400).collect()).collect();
    if out.is_empty() {
        let tail: Vec<&str> = log.lines().rev().filter(|l| !l.trim().is_empty()).take(10).collect();
        out = tail.into_iter().rev().map(|l| l.trim().chars().take(400).collect()).collect();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords_are_blanked() {
        let r = Redactor::new(vec!["hunter2".into()]);
        for (raw, want) in [
            ("Server=db;User Id=sa;Password=p@ss;Encrypt=yes", "Server=db;User Id=sa;Password=***;Encrypt=yes"),
            (r#"{"ApiKey": "abc def", "x": 1}"#, r#"{"ApiKey": "***", "x": 1}"#),
            ("logging in with hunter2 now", "logging in with *** now"),
            ("PWD = '密码 一'", "PWD = '***'"),
            ("CancellationToken token was cancelled", "CancellationToken token was cancelled"),
            ("token:", "token:"),
            ("fetching https://me:s3cr3t@host.example/x and http://host:80/a@b", "fetching https://me:***@host.example/x and http://host:80/a@b"),
            ("Authorization: Bearer abcdefghijklmnop.qrs", "Authorization: Bearer ***"),
            ("using ghp_0123456789abcdefghij now", "using *** now"),
            ("token=ghp_0123456789abcdefghij;x", "token=***;x"),
            ("the bearer of news; npm_config", "the bearer of news; npm_config"),
        ] {
            assert_eq!(r.line(raw), want);
        }
    }

    #[test]
    fn a_failure_is_summed_up_by_its_errors() {
        let log =
            "restoring\nA.cs(1,2): error CS1002: ; expected [x.csproj]\nBuild FAILED.\nA.cs(1,2): error CS1002: ; expected [x.csproj]\n    0 Warning(s)\n";
        assert_eq!(summary(log), ["A.cs(1,2): error CS1002: ; expected [x.csproj]", "Build FAILED."]);
        assert_eq!(summary("one\ntwo\n\n"), ["one", "two"]);
    }

    #[test]
    fn warnings_do_not_hide_the_error() {
        let mut log = String::new();
        for i in 0..30 {
            log += &format!("P{i}.csproj : warning NU1900: 取得套件弱點資料時發生錯誤: 無法載入來源\n");
            log += &format!("step {i} failed, trying again\n");
        }
        log += "A.cs(116,38): error CS0246: 找不到類型或命名空間名稱 'ICopied' [P.csproj]\n";
        let got = summary(&log);
        assert_eq!(got.len(), 20);
        assert_eq!(got[0], "A.cs(116,38): error CS0246: 找不到類型或命名空間名稱 'ICopied' [P.csproj]");
        assert_eq!(got[1], "step 0 failed, trying again");
        assert!(!got.iter().any(|l| l.contains("warning")), "{got:?}");
    }
}
