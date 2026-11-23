use html5gum::{DefaultEmitter, Token, Tokenizer};

/// Tokenize the complete HTML block so comments and script text cannot become image tags.
pub(super) fn images(html: &str) -> impl Iterator<Item = (String, String)> + '_ {
    let mut emitter = DefaultEmitter::<()>::default();
    emitter.naively_switch_states(true);
    Tokenizer::new_with_emitter(html, emitter).filter_map(|token| {
        let Token::StartTag(mut tag) = token.ok()? else {
            return None;
        };
        if tag.name != b"img" {
            return None;
        }
        let src = String::from_utf8(tag.attributes.remove(b"src".as_slice())?.value.0).ok()?;
        let mut alt = tag
            .attributes
            .remove(b"alt".as_slice())
            .and_then(|v| String::from_utf8(v.value.0).ok())
            .unwrap_or_default();
        alt = alt.replace(char::is_control, " ");
        Some((src, alt))
    })
}
