//! Allocation-free port of SaBA's HTML tokenizer and fixed-width text layout.
//! Upstream: d0iasm/saba, core/src/renderer/html/token.rs. See licenses/saba.txt.
#[derive(Clone, Copy)]
enum State {
    BeforeAttributeName,
    AttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    AttributeValueQuoted(u8),
    AttributeValueUnquoted,
}
pub enum Token<'a> {
    Text(&'a [u8]),
    Tag {
        name: &'a [u8],
        end: bool,
        href: &'a [u8],
    },
}
pub struct Tokens<'a> {
    input: &'a [u8],
}
impl<'a> Tokens<'a> {
    pub fn new(input: &'a [u8]) -> Self {
        Self { input }
    }
}
impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let data = self.input;
            if data.is_empty() {
                return None;
            }
            if data[0] != b'<' {
                let n = data.iter().position(|&b| b == b'<').unwrap_or(data.len());
                self.input = &data[n..];
                return Some(Token::Text(&data[..n]));
            }
            if data.starts_with(b"<!--") {
                let n = data
                    .windows(3)
                    .position(|s| s == b"-->")
                    .map_or(data.len(), |n| n + 3);
                self.input = &data[n..];
                continue;
            }
            let end = data.get(1) == Some(&b'/');
            let start = if end { 2 } else { 1 };
            if !data.get(start).is_some_and(u8::is_ascii_alphabetic) {
                if data.get(1) == Some(&b'!') {
                    self.input = &data[data
                        .iter()
                        .position(|&c| c == b'>')
                        .map_or(data.len(), |n| n + 1)..];
                    continue;
                }
                self.input = &data[1..];
                return Some(Token::Text(&data[..1]));
            }
            let mut i = start;
            while i < data.len()
                && !data[i].is_ascii_whitespace()
                && !matches!(data[i], b'/' | b'>')
            {
                i += 1;
            }
            let name = &data[start..i];
            let mut state = State::BeforeAttributeName;
            let mut attr_start = 0;
            let mut is_href = false;
            let mut value_start = 0;
            let mut href: &[u8] = &[];
            while i < data.len() {
                let c = data[i];
                match state {
                    State::BeforeAttributeName => {
                        if c == b'>' {
                            break;
                        }
                        if !c.is_ascii_whitespace() && c != b'/' {
                            attr_start = i;
                            state = State::AttributeName;
                        }
                    }
                    State::AttributeName => {
                        if c.is_ascii_whitespace() || matches!(c, b'=' | b'>' | b'/') {
                            is_href = data[attr_start..i].eq_ignore_ascii_case(b"href");
                            state = State::AfterAttributeName;
                            continue;
                        }
                    }
                    State::AfterAttributeName => {
                        if c == b'=' {
                            state = State::BeforeAttributeValue;
                        } else if !c.is_ascii_whitespace() {
                            state = State::BeforeAttributeName;
                            continue;
                        }
                    }
                    State::BeforeAttributeValue => {
                        if matches!(c, b'\'' | b'"') {
                            value_start = i + 1;
                            state = State::AttributeValueQuoted(c);
                        } else if !c.is_ascii_whitespace() {
                            value_start = i;
                            state = State::AttributeValueUnquoted;
                            continue;
                        }
                    }
                    State::AttributeValueQuoted(quote) => {
                        if c == quote {
                            if is_href && href.is_empty() {
                                href = &data[value_start..i];
                            }
                            state = State::BeforeAttributeName;
                        }
                    }
                    State::AttributeValueUnquoted => {
                        if c.is_ascii_whitespace() || c == b'>' {
                            if is_href && href.is_empty() {
                                href = &data[value_start..i];
                            }
                            state = State::BeforeAttributeName;
                            continue;
                        }
                    }
                }
                i += 1;
            }
            self.input = &data[(i + 1).min(data.len())..];
            return Some(Token::Tag { name, end, href });
        }
    }
}

pub const MAX_LINKS: usize = 32;
#[derive(Clone, Copy)]
pub struct Link {
    pub start: usize,
    pub end: usize,
    pub url: [u8; 192],
    pub len: usize,
}
impl Link {
    pub const EMPTY: Self = Self {
        start: 0,
        end: 0,
        url: [0; 192],
        len: 0,
    };
}

pub fn layout(html: &[u8], out: &mut [u8], links: &mut [Link; MAX_LINKS]) -> (usize, usize) {
    let mut used = 0;
    let mut count = 0;
    let mut hidden: Option<&[u8]> = None;
    let mut active: Option<usize> = None;
    for token in Tokens::new(html) {
        match token {
            Token::Tag { name, end, href } => {
                if let Some(tag) = hidden {
                    if end && name.eq_ignore_ascii_case(tag) {
                        hidden = None;
                    }
                    continue;
                }
                if !end
                    && [b"script".as_slice(), b"style", b"head", b"template"]
                        .iter()
                        .any(|t| name.eq_ignore_ascii_case(t))
                {
                    hidden = Some(name);
                    continue;
                }
                if name.eq_ignore_ascii_case(b"a") {
                    if let Some(index) = active.take() {
                        links[index].end = used;
                    }
                    if !end && count < links.len() && !href.is_empty() && href.len() <= 192 {
                        let link = &mut links[count];
                        link.start = used;
                        link.end = used;
                        link.len = href.len();
                        link.url[..href.len()].copy_from_slice(href);
                        active = Some(count);
                        count += 1;
                    }
                }
                if [
                    b"p".as_slice(),
                    b"br",
                    b"h1",
                    b"h2",
                    b"h3",
                    b"div",
                    b"li",
                    b"tr",
                    b"header",
                    b"section",
                ]
                .iter()
                .any(|t| name.eq_ignore_ascii_case(t))
                    && used > 0
                    && used < out.len()
                    && out[used - 1] != b'\n'
                {
                    out[used] = b'\n';
                    used += 1;
                }
                if !end
                    && [b"h1".as_slice(), b"h2", b"h3"]
                        .iter()
                        .any(|tag| name.eq_ignore_ascii_case(tag))
                    && used < out.len()
                {
                    out[used] = 2;
                    used += 1;
                }
            }
            Token::Text(mut text) if hidden.is_none() => {
                while !text.is_empty() && used < out.len() {
                    let mut c = text[0];
                    let mut consumed = 1;
                    if c == b'&' {
                        for (entity, byte) in [
                            (b"&amp;".as_slice(), b'&'),
                            (b"&lt;", b'<'),
                            (b"&gt;", b'>'),
                            (b"&quot;", b'"'),
                            (b"&#39;", b'\''),
                            (b"&nbsp;", b' '),
                        ] {
                            if text.starts_with(entity) {
                                c = byte;
                                consumed = entity.len();
                                break;
                            }
                        }
                    }
                    text = &text[consumed..];
                    if c.is_ascii_whitespace() {
                        if used == 0 || out[used - 1].is_ascii_whitespace() {
                            continue;
                        }
                        c = b' ';
                    } else if !c.is_ascii_graphic() {
                        continue;
                    }
                    out[used] = c;
                    used += 1;
                }
            }
            _ => {}
        }
    }
    if let Some(index) = active {
        links[index].end = used;
    }
    (used, count)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn handles_attributes_and_ignores_hidden_text() {
        let mut out = [0; 128];
        let mut links = [Link::EMPTY; MAX_LINKS];
        let(n,k)=layout(br#"<HEAD>x</HEAD><p>Go <a title="x > y" HREF='/page'>there</a> &amp; back</p><script>ignored</script>"#,&mut out,&mut links);
        assert_eq!(&out[..n], b"Go there & back\n");
        assert_eq!(k, 1);
        assert_eq!(&out[links[0].start..links[0].end], b"there");
        assert_eq!(&links[0].url[..links[0].len], b"/page");
    }
    #[test]
    fn incomplete_markup_is_bounded() {
        let mut out = [0; 2];
        let mut links = [Link::EMPTY; MAX_LINKS];
        assert_eq!(layout(b"abc<a href='unfinished", &mut out, &mut links).0, 2);
    }
}
