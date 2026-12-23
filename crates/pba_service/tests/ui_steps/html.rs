//! Reading the HTML the server rendered: input tags and attribute values.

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
