//! Which items of WebView2's menu of the right button stay in it. A name is the engine's own word
//! for the item, not its label: the labels are translated into the language of Windows, the names
//! are not.

/// The items a field of a letter is about.
const EDITS: &[&str] = &[
    "cut",
    "copy",
    "paste",
    "pasteAndMatchStyle",
    "selectAll",
    "undo",
    "redo",
    "addToDictionary",
    "addToDictionaryAndIgnore",
];

/// The items of a picture that is read, not edited.
const COPIES: &[&str] = &["copy", "copyImage"];

/// The name the engine gives an item it has none for: one of Chromium's own, newer than this list.
/// It stays in a field, for there is no telling what it is; the suggestions of the spelling are
/// among them.
const NAMELESS: &str = "unknown";

/// Whether the item stays; `picture` for the menu of a picture that is read.
pub fn stays(name: &str, picture: bool) -> bool {
    if picture {
        return COPIES.contains(&name);
    }
    name == NAMELESS || EDITS.contains(&name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What WebView2 offers on a picture that is a link too.
    const PICTURE: &[&str] = &[
        "openLinkInNewWindow",
        "saveLinkAs",
        "copyLinkLocation",
        "saveImageAs",
        "copyImage",
        "copyImageLocation",
        "unknown",
        "inspectElement",
    ];

    #[test]
    fn a_picture_is_copied_and_nothing_else() {
        let kept: Vec<_> = PICTURE.iter().filter(|name| stays(name, true)).collect();
        assert_eq!(kept, [&"copyImage"]);
    }

    #[test]
    fn a_field_keeps_its_edits_and_its_spelling_alone() {
        for name in EDITS.iter().chain(&[NAMELESS]) {
            assert!(stays(name, false), "{name}");
        }
        for name in ["copyImage", "reload", "saveAs", "inspectElement", "emoji"] {
            assert!(!stays(name, false), "{name}");
        }
    }
}
