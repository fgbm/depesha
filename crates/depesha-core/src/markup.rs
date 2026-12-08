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

// Elements, attributes, comments and errors of one letter: about 250 MB built.
const MOST_KEPT: usize = 1_000_000;
// Elements open at a time: the parser looks through all of them at almost every tag.
const MOST_OPEN: usize = 10_000;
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
    for piece in pieces(&html_to_text(html).replace('\0', ""), TEXT_PIECE) {
        shown += "<span>";
        shown += &piece.replace('&', "&amp;").replace('<', "&lt;");
        shown += "</span>";
    }
    Cow::Owned(shown + "</div>")
}

fn pieces(mut rest: &str, size: usize) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        let (piece, after) = rest.split_at(rest.ceil_char_boundary(size));
        rest = after;
        (!piece.is_empty()).then_some(piece)
    })
}

fn fits(html: &str, longest: Duration) -> bool {
    let started = Instant::now();
    // The same call as ammonia's, or the two would build different trees.
    let mut parser = parse_fragment(
        Measure::default(),
        ParseOpts::default(),
        QualName::new(None, ns!(html), local_name!("div")),
        Vec::new(),
        false,
    );
    for piece in pieces(html, PIECE) {
        parser.process(piece.into());
        let measured = &parser.tokenizer.sink.sink;
        let open = Rc::strong_count(&measured.open);
        if measured.kept.get() > MOST_KEPT || open > MOST_OPEN || started.elapsed() > longest {
            return false;
        }
    }
    parser.finish() <= MOST_KEPT
}

// A tree that is counted and not built: the parser itself holds the elements that are open.
#[derive(Default)]
struct Measure {
    kept: Cell<usize>,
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
    fn keep(&self, count: usize) {
        self.kept.set(self.kept.get() + count);
    }

    // The real tree goes through a whole list of siblings or attributes here.
    fn look_through(&self) {
        self.keep(self.kept.get() / 1000);
    }

    // See `TEXT_PIECE`. Counted so that short texts cost nothing.
    fn look_through_text(&self, text: &str, length: usize) {
        let stops = text.bytes().filter(|b| matches!(b, b'&' | 0xC2)).count();
        self.keep(stops.saturating_mul(length) / 100_000);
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
    type Output = usize;
    type ElemName<'a> = ExpandedName<'a>;

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> Rc<Element> {
        self.keep(1 + attrs.len());
        for attr in &attrs {
            self.look_through_text(&attr.value, attr.value.len());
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
        self.keep(1);
    }

    fn add_attrs_if_missing(&self, _: &Rc<Element>, attrs: Vec<Attribute>) {
        self.keep(attrs.len());
        self.look_through();
    }

    fn append(&self, _: &Rc<Element>, child: NodeOrText<Rc<Element>>) {
        self.add_text(&self.text, &child);
    }

    // All the text misplaced in a table goes before it, whatever stands between.
    fn append_before_sibling(&self, _: &Rc<Element>, child: NodeOrText<Rc<Element>>) {
        self.add_text(&self.moved_text, &child);
        self.look_through();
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

    fn finish(self) -> usize {
        self.kept.get()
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
}
