use std::fmt::Write;
use toml::Value;

fn lit(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => o.push_str("\\\\"),
            '"' => o.push_str("\\\""),
            '$' => o.push_str("\\$"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 32 || c as u32 == 127 => { let _ = write!(o, "\\{:03o}", c as u32); }
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn chars_to(hay: &str, byte: usize) -> Option<usize> {
    if !hay.is_char_boundary(byte) { return None; }
    Some(hay[..byte].chars().count())
}

fn big_count(regex: &str) -> bool {
    let b = regex.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            let mut j = i + 1;
            let mut v = 0usize;
            while j < b.len() && (b[j].is_ascii_digit() || b[j] == b',') {
                if b[j] == b',' { v = 0; } else { v = v * 10 + (b[j] - b'0') as usize; if v > 1000 { return true; } }
                j += 1;
            }
        }
        i += 1;
    }
    false
}

fn span(v: &Value) -> Option<(usize, usize)> {
    let a = v.as_array()?;
    if a.len() == 2 && a[0].is_integer() { Some((a[0].as_integer()? as usize, a[1].as_integer()? as usize)) } else { None }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap();
    let mut files = vec![];
    let mut stack = vec![std::path::PathBuf::from(&dir)];
    while let Some(p) = stack.pop() {
        for e in std::fs::read_dir(&p).unwrap() {
            let e = e.unwrap().path();
            if e.is_dir() { stack.push(e); } else if e.extension().map_or(false, |x| x == "toml") { files.push(e); }
        }
    }
    files.sort();
    let mut cases = String::new();
    let mut rejects = String::new();
    let (mut kept, mut skipped, mut bad) = (0, 0, 0);
    let mut why: std::collections::BTreeMap<&str, usize> = Default::default();
    for f in &files {
        let group = f.strip_prefix(&dir).unwrap().with_extension("").display().to_string();
        let v: Value = std::fs::read_to_string(f).unwrap().parse().unwrap();
        for t in v["test"].as_array().unwrap() {
            let t = t.as_table().unwrap();
            let name = t["name"].as_str().unwrap();
            let regex = t["regex"].as_str();
            let hay = t["haystack"].as_str();
            let mut skip = |r: &'static str| { *why.entry(r).or_default() += 1; skipped += 1; };
            let (Some(regex), Some(hay)) = (regex, hay) else { skip("set or non-string"); continue };
            if t.contains_key("bounds") { skip("bounds"); continue; }
            if t.contains_key("line-terminator") { skip("line-terminator"); continue; }
            let ascii = regex.is_ascii() && hay.is_ascii() && !regex.contains("(?-u") && !regex.contains("(?u");
            let limit = t.get("match-limit").and_then(|m| m.as_integer()).unwrap_or(0);
            let anchored = t.get("anchored").is_some();
            if anchored && limit != 1 { skip("anchored, many"); continue; }
            if t.get("match-kind").map_or(false, |m| m.as_str() != Some("leftmost-first")) { skip("match-kind"); continue; }
            if t.get("search-kind").map_or(false, |m| m.as_str() != Some("leftmost")) { skip("search-kind"); continue; }
            if !ascii && t.get("utf8").map_or(false, |m| m.as_bool() == Some(false)) { skip("utf8=false"); continue; }
            if !ascii && t.get("unicode").map_or(false, |m| m.as_bool() == Some(false)) { skip("unicode=false"); continue; }
            if t.get("unescape").map_or(false, |m| m.as_bool() == Some(true)) { skip("unescape"); continue; }
            if regex.contains("(?") && regex.split("(?").skip(1).any(|r| r.split(|c| c == ')' || c == ':').next().map_or(false, |f| f.chars().any(|c| matches!(c, 'u' | 'U' | 'R')))) { skip("flags u U R"); continue; }
            let fold = t.get("case-insensitive").map_or(false, |m| m.as_bool() == Some(true)) || regex.contains("(?i") || regex.contains("(?-i");
            let wordy = ["\\w", "\\W", "\\d", "\\D", "\\s", "\\S", "\\b", "\\B"].iter().any(|k| regex.contains(k));
            if regex.contains("\\b{") || regex.contains("\\B{") { skip("word boundary kinds"); continue; }
            if (!regex.is_ascii() || !hay.is_ascii()) && (wordy || fold) { skip("unicode semantics"); continue; }
            if big_count(regex) { skip("count above 1000"); continue; }
            if regex.contains("\\p") || regex.contains("\\P") || regex.contains("\\X") { skip("unicode property"); continue; }
            let flags = if t.get("case-insensitive").map_or(false, |m| m.as_bool() == Some(true)) { "i" } else { "" };
            let id = format!("{group}/{name}");
            if t.get("compiles").map_or(false, |m| m.as_bool() == Some(false)) {
                let _ = writeln!(rejects, "    // {id}\n    [{}], true,", lit(regex));
                continue;
            }
            let wrapped;
            let regex = if anchored { wrapped = format!("\\A(?:{regex})"); wrapped.as_str() } else { regex };
            let mut out = String::new();
            let mut ok = true;
            for m in t["matches"].as_array().unwrap() {
                let groups: Vec<Option<(usize, usize)>> = if let Some(s) = span(m) { vec![Some(s)] } else {
                    m.as_array().unwrap().iter().map(|g| if g.as_array().map_or(false, |a| a.is_empty()) { None } else { span(g) }).collect()
                };
                let Some(Some((s, e))) = groups.first().copied() else { ok = false; break };
                let (Some(cs), Some(ce)) = (chars_to(hay, s), chars_to(hay, e)) else { ok = false; break };
                let mut texts = vec![];
                for g in &groups[1..] {
                    texts.push(match g {
                        None => "nil".to_string(),
                        Some((a, b)) => match (chars_to(hay, *a), chars_to(hay, *b)) { (Some(_), Some(_)) => lit(&hay[*a..*b]), _ => { ok = false; String::new() } },
                    });
                }
                if !out.is_empty() { out.push_str(", "); }
                let _ = write!(out, "{{start: {cs}, end: {ce}, groups: [{}]}}", texts.join(", "));
            }
            if !ok { bad += 1; continue; }
            kept += 1;
            let _ = writeln!(cases, "    // {id}\n    [{}, {}, {}, {limit}], [{out}],", lit(regex), lit(hay), lit(flags));
        }
    }
    eprintln!("kept {kept}, skipped {skipped}, unconvertible {bad}, rejects {}", rejects.matches("true,").count());
    for (k, c) in why { eprintln!("  {k}: {c}"); }
    println!("// Cases from the Rust `regex` crate's test data (regex 1.13.2, testdata/*.toml, MIT OR Apache-2.0),\n// converted to character positions by scripts/regex-corpus; do not edit by hand. Each case is\n// the pattern, the text, the flags and a limit on matches (0 for all), then the matches as\n// start, end and the group texts, with nil for a group that took no part.\n");
    println!("val regex = import(\"slug.text.regex\")\nval {{map}} = import(\"slug.std\")\nval {{assertThrows}} = import(\"slug.test\")\n\ntype Found = {{| start: num, end: num, groups: list<str|nil> |}}\n");
    println!("@testWith(\n{cases})\nval matches = fn(pattern:str, text:str, flags:str, limit:num):list<Found> {{\n    val found = text /> regex.findAll(regex.compile(pattern, flags))\n    val kept = if (limit > 0 && len(found) > limit) {{ found[0:limit] }} else {{ found }}\n    map(kept, fn(m:regex.Match):Found {{ {{start: m.start, end: m.end, groups: m.groups}} }})\n}}\n");
    println!("@testWith(\n{rejects})\nval rejects = fn(pattern:str):bool {{\n    assertThrows(fn() {{ regex.compile(pattern) }})\n    true\n}}");
}
