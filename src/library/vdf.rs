//! Valve's text "KeyValues" files (libraryfolders.vdf, appmanifest_*.acf):
//! `"key" "value"` pairs and `"key" { ... }` groups.

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Text(String),
    Group(Vec<(String, Node)>),
}

impl Node {
    /// A child by name, any case.
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Group(items) => items.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v),
            Node::Text(_) => None,
        }
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        match self.get(key)? {
            Node::Text(s) => Some(s),
            Node::Group(_) => None,
        }
    }

    pub fn items(&self) -> &[(String, Node)] {
        match self {
            Node::Group(items) => items,
            Node::Text(_) => &[],
        }
    }
}

/// Reads a whole file: a group holding its top-level entries.
pub fn parse(src: &str) -> Node {
    let mut p = Parser { s: src.as_bytes(), i: 0 };
    Node::Group(p.group())
}

struct Parser<'a> {
    s: &'a [u8],
    i: usize,
}

enum Tok {
    Str(String),
    Open,
    Close,
}

impl Parser<'_> {
    fn group(&mut self) -> Vec<(String, Node)> {
        let mut items = Vec::new();
        loop {
            let key = match self.next() {
                Some(Tok::Str(k)) => k,
                Some(Tok::Open) => continue,
                Some(Tok::Close) | None => return items,
            };
            match self.next() {
                Some(Tok::Str(v)) => items.push((key, Node::Text(v))),
                Some(Tok::Open) => {
                    let inner = self.group();
                    items.push((key, Node::Group(inner)));
                }
                Some(Tok::Close) | None => return items,
            }
        }
    }

    fn next(&mut self) -> Option<Tok> {
        let s = self.s;
        loop {
            while self.i < s.len() && s[self.i].is_ascii_whitespace() {
                self.i += 1;
            }
            if self.i + 1 < s.len() && s[self.i] == b'/' && s[self.i + 1] == b'/' {
                while self.i < s.len() && s[self.i] != b'\n' {
                    self.i += 1;
                }
                continue;
            }
            break;
        }
        let c = *s.get(self.i)?;
        self.i += 1;
        match c {
            b'{' => Some(Tok::Open),
            b'}' => Some(Tok::Close),
            b'"' => {
                let mut out = Vec::new();
                while self.i < s.len() && s[self.i] != b'"' {
                    if s[self.i] == b'\\' && self.i + 1 < s.len() {
                        self.i += 1;
                        out.push(match s[self.i] {
                            b'n' => b'\n',
                            b't' => b'\t',
                            other => other,
                        });
                    } else {
                        out.push(s[self.i]);
                    }
                    self.i += 1;
                }
                self.i += 1;
                Some(Tok::Str(String::from_utf8_lossy(&out).into_owned()))
            }
            // An unquoted word (older files).
            _ => {
                let start = self.i - 1;
                while self.i < s.len() && !s[self.i].is_ascii_whitespace() && !matches!(s[self.i], b'{' | b'}' | b'"') {
                    self.i += 1;
                }
                Some(Tok::Str(String::from_utf8_lossy(&s[start..self.i]).into_owned()))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_steam_files() {
        let src = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"apps" { "228980" "1" }
	}
	"1"		"D:\\Old"
}"#;
        let root = parse(src);
        let lf = root.get("LibraryFolders").unwrap();
        assert_eq!(lf.get("0").unwrap().text("path"), Some(r"C:\Program Files (x86)\Steam"));
        assert_eq!(lf.text("1"), Some(r"D:\Old"));
        assert_eq!(lf.items().len(), 2);
    }
}
