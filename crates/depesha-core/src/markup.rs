// The size of the tree a letter's HTML makes, found out before the tree is built.

use std::borrow::Cow;
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode};
use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::TreeSink;
use html5ever::{Attribute, ExpandedName, ParseOpts, QualName, local_name, ns, parse_fragment};
use mail_parser::decoders::html::html_to_text;

use crate::message::HIDDEN_TAGS;

// Elements, attributes, comments and errors of one letter: about 250 MB built.
const MOST_KEPT: usize = 1_000_000;
// Elements open at a time: the parser looks through all of them at almost every tag.
const MOST_OPEN: usize = 2_000;
const LONGEST: Duration = Duration::from_secs(5);

// Bytes parsed between two looks at the limits.
const PIECE: usize = 64;

// Bytes of one text: the serializer looks ahead in it at every `&` and no-break space.
const TEXT_PIECE: usize = 4096;

// The HTML as it is, or its text alone if it is too large to build.
pub(crate) fn buildable(html: &str) -> Cow<'_, str> {
    if fits(html, LONGEST) {
        return Cow::Borrowed(html);
    }
    let mut shown = String::from("<div style=\"white-space:pre-wrap\">");
    for piece in pieces(&plain_text(html), TEXT_PIECE) {
        shown += "<span>";
        shown += &piece.replace('&', "&amp;").replace('<', "&lt;");
        shown += "</span>";
    }
    Cow::Owned(shown + "</div>")
}

pub(crate) const BLOCKS: [&str; 23] = [
    "p",
    "div",
    "table",
    "tr",
    "caption",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "blockquote",
    "center",
    "hr",
    "section",
    "article",
];

// The letter's words a line to a block, found without a tree.
pub(crate) fn plain_text(html: &str) -> String {
    let mut search = Search::new(html);
    let mut out = String::with_capacity(html.len());
    let (mut at, mut line_start, mut in_pre) = (0, true, false);
    let add = |out: &mut String, text: &str, in_pre: bool| {
        match in_pre {
            true => *out += &text.replace('\n', "<br>"),
            false => *out += text,
        }
        !text.trim().is_empty()
    };
    while let Some(open) = html[at..].find('<').map(|i| at + i) {
        line_start &= !add(&mut out, &html[at..open], in_pre);
        let tag = &search.html[open + 1..];
        if tag.starts_with("!--") {
            at = search.find(open + 2, "-->").map_or(open + 4, |end| end + 3);
            continue;
        }
        let named = tag.strip_prefix('/').unwrap_or(tag);
        let name = named
            .split(|c: char| !c.is_ascii_alphanumeric())
            .next()
            .unwrap_or_default()
            .to_owned();
        let closing = named.len() < tag.len();
        let is_tag = tag.starts_with(|c: char| c.is_ascii_alphabetic() || "/!?".contains(c));
        let Some(end) = search.find(open, ">").filter(|_| is_tag) else {
            out += "&lt;";
            line_start = false;
            at = open + 1;
            continue;
        };
        at = end + 1;
        let name = name.as_str();
        if HIDDEN_TAGS.contains(&name) && !closing {
            at = search.find(at, &format!("</{name}")).unwrap_or(at);
        } else if name == "br" || (BLOCKS.contains(&name) && !line_start) {
            out += "<br>";
            line_start = true;
        } else if matches!(name, "td" | "th") {
            out.push(' ');
        }
        if name == "pre" {
            in_pre = !closing;
        }
    }
    add(&mut out, &html[at..], in_pre);
    html_to_text(&out).replace('\0', "")
}

// What is not found once is not looked for again: it is not further on either.
struct Search {
    html: String,
    absent: Vec<String>,
}

impl Search {
    fn new(html: &str) -> Self {
        Self {
            html: html.to_ascii_lowercase(),
            absent: Vec::new(),
        }
    }

    fn find(&mut self, from: usize, what: &str) -> Option<usize> {
        if self.absent.iter().any(|a| a == what) {
            return None;
        }
        let found = self.html[from..].find(what).map(|i| from + i);
        if found.is_none() {
            self.absent.push(what.to_owned());
        }
        found
    }
}

fn pieces(mut rest: &str, size: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let mut end = rest.ceil_char_boundary(size);
        // The parser drops a byte order mark at the start of whatever it is given.
        while rest[end..].starts_with('\u{feff}') {
            end += '\u{feff}'.len_utf8();
        }
        let (piece, after) = rest.split_at(end);
        rest = after;
        (!piece.is_empty()).then_some(piece)
    })
}

fn fits(html: &str, longest: Duration) -> bool {
    let started = Instant::now();
    let limits = |m: &Measure| m.size() <= MOST_KEPT && m.depth() <= MOST_OPEN && started.elapsed() <= longest;
    measure(html, PIECE, limits).is_some_and(|m| m.size() <= MOST_KEPT)
}

// `None` when what is parsed so far is out of the limits.
fn measure(html: &str, piece: usize, limits: impl Fn(&Measure) -> bool) -> Option<Measure> {
    // The same call as ammonia's, or the two would build different trees.
    let mut parser = parse_fragment(
        Measure::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("div")),
        Vec::new(),
        false,
    );
    for piece in pieces(html, piece) {
        parser.process(piece.into());
        if !limits(&parser.tokenizer.sink.sink) {
            return None;
        }
    }
    Some(parser.finish())
}

// A tree that is counted and not built: the parser itself holds the elements that are open.
#[derive(Default)]
struct Measure {
    kept: Cell<usize>,
    errors: Cell<usize>,
    looked_through: Cell<usize>,
    open: Rc<()>,
    text: Cell<usize>,
    moved_text: Cell<usize>,
}

struct Element {
    name: QualName,
    mathml_holds_html: bool,
    _open: Rc<()>,
}

impl Measure {
    fn size(&self) -> usize {
        self.kept.get() + self.errors.get() + self.looked_through.get() / 100_000
    }

    fn depth(&self) -> usize {
        Rc::strong_count(&self.open)
    }

    fn keep(&self, count: usize) {
        self.kept.set(self.kept.get() + count);
    }

    fn look_through(&self, count: usize, times: usize) {
        let more = count.saturating_mul(times);
        self.looked_through.set(self.looked_through.get().saturating_add(more));
    }

    // The real tree goes through a whole list of siblings or attributes here.
    fn look_through_all(&self) {
        self.look_through(self.kept.get(), 100);
    }

    // See `TEXT_PIECE`.
    fn look_through_text(&self, text: &str, length: usize) {
        let stops = text.bytes().filter(|b| matches!(b, b'&' | 0xC2)).count();
        self.look_through(length, stops);
    }

    fn add_text(&self, length: &Cell<usize>, child: &NodeOrText<Rc<Element>>) {
        if let NodeOrText::AppendText(text) = child {
            length.set(length.get() + text.len());
            self.look_through_text(text, length.get());
        }
    }

    fn element(&self, name: QualName, flags: &ElementFlags) -> Rc<Element> {
        Rc::new(Element {
            name,
            mathml_holds_html: flags.mathml_annotation_xml_integration_point,
            _open: self.open.clone(),
        })
    }

    fn unnamed(&self) -> Rc<Element> {
        self.element(QualName::new(None, ns!(), local_name!("")), &ElementFlags::default())
    }
}

impl TreeSink for Measure {
    type Handle = Rc<Element>;
    type Output = Self;
    type ElemName<'a> = ExpandedName<'a>;

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Rc<Element> {
        self.keep(1 + attrs.len());
        for attr in &attrs {
            self.look_through_text(&attr.value, attr.value.len());
        }
        // The cleaner climbs to the root from each of these.
        if &*name.local == "selectedcontent" {
            self.look_through(self.depth(), 1000);
        }
        self.text.set(0);
        self.element(name, &flags)
    }

    fn create_comment(&self, _: StrTendril) -> Rc<Element> {
        self.keep(1);
        self.unnamed()
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> Rc<Element> {
        self.keep(1);
        self.unnamed()
    }

    fn parse_error(&self, _: Cow<'static, str>) {
        self.errors.set(self.errors.get() + 1);
    }

    fn add_attrs_if_missing(&self, _: &Rc<Element>, attrs: Vec<Attribute>) {
        self.keep(attrs.len());
        self.look_through_all();
    }

    fn append(&self, _: &Rc<Element>, child: NodeOrText<Rc<Element>>) {
        self.add_text(&self.text, &child);
    }

    // All the text misplaced in a table goes before it, whatever stands between.
    fn append_before_sibling(&self, _: &Rc<Element>, child: NodeOrText<Rc<Element>>) {
        self.add_text(&self.moved_text, &child);
        self.look_through_all();
    }

    fn append_based_on_parent_node(&self, table: &Rc<Element>, _: &Rc<Element>, child: NodeOrText<Rc<Element>>) {
        self.append_before_sibling(table, child);
    }

    fn elem_name<'a>(&'a self, element: &'a Rc<Element>) -> ExpandedName<'a> {
        element.name.expanded()
    }

    fn same_node(&self, x: &Rc<Element>, y: &Rc<Element>) -> bool {
        Rc::ptr_eq(x, y)
    }

    fn is_mathml_annotation_xml_integration_point(&self, element: &Rc<Element>) -> bool {
        element.mathml_holds_html
    }

    fn get_document(&self) -> Rc<Element> {
        self.unnamed()
    }

    fn get_template_contents(&self, template: &Rc<Element>) -> Rc<Element> {
        template.clone()
    }

    fn finish(self) -> Self {
        self
    }

    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}
    fn remove_from_parent(&self, _: &Rc<Element>) {}
    fn reparent_children(&self, _: &Rc<Element>, _: &Rc<Element>) {}
    fn set_quirks_mode(&self, _: QuirksMode) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_that_takes_too_long_to_parse_does_not_fit() {
        assert!(fits("<p>x", LONGEST));
        assert!(!fits("<p>x", Duration::ZERO));
    }

    #[test]
    fn a_long_letter_fits() {
        let paragraph =
            "<p class=MsoNormal><span lang=EN-US style='color:black'>Текст письма&nbsp;<br/></span></p>\r\n";
        for html in [paragraph.repeat(5_000), "Строка &amp; ещё&nbsp;одна\n".repeat(5_000)] {
            assert!(matches!(buildable(&html), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn a_long_text_of_nothing_but_escapes_is_divided() {
        let text = "\u{a0}".repeat(400_000);
        for html in [text.clone(), format!("<p title=\"{text}\">"), format!("<table>{text}x")] {
            assert!(matches!(buildable(&html), Cow::Owned(_)));
        }
        let spans = buildable(&text).matches("<span>").count();
        assert_eq!(spans, text.len().div_ceil(TEXT_PIECE));
    }

    #[test]
    fn what_is_looked_through_for_every_element_and_escape_is_counted() {
        let depth = "<div>".repeat(1500);
        let inner = "<selectedcontent></selectedcontent>".repeat(1000);
        let size = |html: &str| measure(html, PIECE, |_| true).unwrap().size();
        assert!(size(&(depth + &inner)) > 1500 + 1000 + 10_000);

        let text = "x".repeat(90_000) + &"&amp;".repeat(1000);
        assert!((900..1000).contains(&size(&text)), "{}", size(&text));
    }

    #[test]
    fn the_text_of_a_letter_keeps_its_lines_and_cells() {
        let text = |html: &str| plain_text(html).trim().replace(" \n", "\n").replace("\n ", "\n");
        for (html, want) in [
            ("<div>a</div><div>b</div>", "a\nb"),
            (
                "<div><div><p>a</p></div></div><h1>b</h1><ul><li>c<li>d</ul>",
                "a\nb\nc\nd",
            ),
            ("a<br>b<BR/><br>c", "a\nb\n\nc"),
            (
                "<table><tr><td>a</td><td>b</td></tr><tr><th>c<th>d</table>e",
                "a b\nc d\ne",
            ),
            ("<pre>a\r\nb</pre>c\nd", "a\nb\nc d"),
            ("<b>a</b>b <i>c</i>", "ab c"),
            (
                "a<style>p > b {}</style><SCRIPT>if (a<b) </p></Script><title>t</title>b",
                "ab",
            ),
            ("<style>a", "a"),
            ("<head><title>t</title>a", "a"),
            ("a<!---->b<!-->c<!--->d<!--- x --->e<!-- <p> -->f", "abcdef"),
            ("a<!-- b", "a b"),
            ("a < b <3 &lt;i&gt; &amp;amp; c", "a < b <3 <i> &amp; c"),
            ("a <b", "a <b"),
            ("a<!doctype html><?xml?></>b", "ab"),
            ("<p>\0a", "a"),
        ] {
            assert_eq!(text(html), want, "{html}");
        }
        let shown = buildable(&format!("{}<p>&lt;script&gt;x</p><p>y", "<div>".repeat(20_000))).into_owned();
        assert!(shown.contains("&lt;script>x\ny"), "{shown}");
    }

    #[test]
    fn the_text_of_a_long_letter_is_found_at_once() {
        let started = Instant::now();
        for part in [
            "<!--", "<style>", "<title>", "<p", "<", "<p>", "\n<div>", "<pre>\n", "</", "&",
        ] {
            plain_text(&part.repeat(400_000));
        }
        assert!(started.elapsed().as_secs() < 20);
    }

    fn made(html: &str, piece: usize) -> usize {
        measure(html, piece, |_| true).unwrap().kept.get()
    }

    #[test]
    fn a_letter_measured_in_pieces_is_the_one_that_is_built() {
        let bom = format!("{}<!\u{feff}--x><p><b></p><p><i>", "x".repeat(PIECE - 2));
        assert_eq!(made(&bom, PIECE), made(&bom, usize::MAX));

        const PARTS: [&str; 64] = [
            "\u{feff}",
            "\u{feff}\u{feff}",
            "<!",
            "--",
            "-->",
            "--!>",
            "<!-->",
            "<!--->",
            "<![CDATA[",
            "]]>",
            "<!DOCTYPE",
            " html",
            "\r",
            "\n",
            "\r\n",
            " PUBLIC \"",
            "<",
            ">",
            "</",
            "/>",
            "\"",
            "'",
            "=",
            " a=",
            " href='x'",
            "&",
            "&amp",
            "&noti;",
            "&#x",
            "&#13;",
            "\0",
            "я",
            "x",
            " ",
            "<p>",
            "</p>",
            "<b 1>",
            "<b 2>",
            "</b>",
            "<a>",
            "</a>",
            "<div>",
            "</div>",
            "<table>",
            "<td>",
            "<tr>",
            "</table>",
            "<pre>",
            "<textarea>",
            "</textarea>",
            "<style>",
            "</style>",
            "<script>",
            "</script>",
            "<meta charset=x>",
            "<title>",
            "</title>",
            "<svg>",
            "</svg>",
            "<math><mi>",
            "<select><option>",
            "<template>",
            "</template>",
            "<plaintext>",
        ];
        let mut seed = 1u32;
        let mut next = |below: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % below
        };
        for _ in 0..2000 {
            let html: String = (0..1 + next(40)).map(|_| PARTS[next(PARTS.len())]).collect();
            for piece in [1, 2, 3, 7, PIECE] {
                assert_eq!(made(&html, piece), made(&html, usize::MAX), "{piece}: {html:?}");
            }
        }
    }
}
