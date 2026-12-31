use std::fmt::Write;

pub struct Xml {
    text: String,
    open: Vec<&'static str>,
}

fn escape(out: &mut String, value: &str) {
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\r' | '\t' => out.push(' '),
            c if u32::from(c) < 0x20 || matches!(c, '\u{FFFE}' | '\u{FFFF}') => {}
            c => out.push(c),
        }
    }
}

pub type Attrs<'a> = &'a [(&'a str, String)];

impl Xml {
    pub fn new() -> Self {
        Self {
            text: "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n".to_owned(),
            open: Vec::new(),
        }
    }

    fn start(&mut self, tag: &str, attrs: Attrs) {
        for _ in 0..self.open.len() {
            self.text.push_str("  ");
        }
        let _ = write!(self.text, "<{tag}");
        for (name, value) in attrs {
            let _ = write!(self.text, " {name}=\"");
            escape(&mut self.text, value);
            self.text.push('"');
        }
    }

    pub fn open(&mut self, tag: &'static str, attrs: Attrs) {
        self.start(tag, attrs);
        self.text.push_str(">\n");
        self.open.push(tag);
    }

    pub fn leaf(&mut self, tag: &str, attrs: Attrs) {
        self.start(tag, attrs);
        self.text.push_str("/>\n");
    }

    pub fn text(&mut self, tag: &str, value: &str) {
        self.start(tag, &[]);
        self.text.push('>');
        escape(&mut self.text, value);
        let _ = writeln!(self.text, "</{tag}>");
    }

    pub fn close(&mut self) {
        if let Some(tag) = self.open.pop() {
            for _ in 0..self.open.len() {
                self.text.push_str("  ");
            }
            let _ = writeln!(self.text, "</{tag}>");
        }
    }

    pub fn finish(mut self) -> String {
        while !self.open.is_empty() {
            self.close();
        }
        self.text
    }
}
