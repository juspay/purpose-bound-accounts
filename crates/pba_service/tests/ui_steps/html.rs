//! Reading the HTML the server rendered: input tags, attribute values and
//! the selected mode.

/// The `<input …>` tags of `content` named `name`, as the server rendered
/// them.
pub fn input_tags<'a>(content: &'a str, name: &str) -> Vec<&'a str> {
    let marker = format!("name=\"{name}\"");
    content
        .match_indices("<input")
        .filter_map(|(start, _)| {
            let end = start + content[start..].find('>')? + 1;
            let tag = &content[start..end];
            tag.contains(&marker).then_some(tag)
        })
        .collect()
}

/// The value of the first `name` attribute in `html`: one tag, or a whole
/// page.
pub fn attribute<'a>(html: &'a str, name: &str) -> Option<&'a str> {
    let marker = format!(" {name}=\"");
    let after = &html[html.find(&marker)? + marker.len()..];
    Some(&after[..after.find('"')?])
}

/// The `value` of the only input named `name`.
pub fn input_value<'a>(content: &'a str, name: &str) -> Option<&'a str> {
    match input_tags(content, name).as_slice() {
        [tag] => attribute(tag, "value"),
        _ => None,
    }
}

/// Whether the `mode` radio button with `value` is selected.
pub fn mode_selected(content: &str, value: &str) -> bool {
    input_tags(content, "mode")
        .iter()
        .find(|tag| attribute(tag, "value") == Some(value))
        .is_some_and(|tag| tag.contains(" checked"))
}
