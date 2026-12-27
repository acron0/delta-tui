//! Templates the user writes in config: commands, views, and finder apps' previews and actions,
//! with `{name}` filled in.

/// `template` with each `{name}` in it, a name being letters, digits, `_` and `-`, replaced by
/// `value(name)`, in one pass, so that a value is never itself filled in; or the first name
/// `value` has nothing for. Braces around anything else, such as `{}` or `{ print $1 }`, are left
/// as they are.
pub(crate) fn fill(
    template: &str,
    value: impl Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let mut filled = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(len) = rest[start + 1..].find('}') else {
            break;
        };
        let name = &rest[start + 1..start + 1 + len];
        filled.push_str(&rest[..start]);
        if is_name(name) {
            filled.push_str(&value(name).ok_or_else(|| name.to_owned())?);
            rest = &rest[start + 2 + len..];
        } else {
            // What follows may yet hold a name, as `{ {id}` does.
            filled.push('{');
            rest = &rest[start + 1..];
        }
    }
    filled.push_str(rest);
    Ok(filled)
}

/// `template` with each `{name}` in `values` filled in, and any other braces left as they are:
/// in a shell or git command, `${HOME}`, `@{upstream}` and awk's `{print}` are not placeholders.
pub(crate) fn fill_known(template: &str, values: &[(&str, String)]) -> String {
    fill(template, |name| {
        Some(match values.iter().find(|(known, _)| *known == name) {
            Some((_, value)) => value.clone(),
            None => format!("{{{name}}}"),
        })
    })
    .expect("every name has a value")
}

/// Whether `template` uses the placeholder `name`.
pub(crate) fn uses(template: &str, name: &str) -> bool {
    template.contains(&format!("{{{name}}}"))
}

fn is_name(text: &str) -> bool {
    !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_not_itself_filled_in() {
        let values = [("a", "{b}".to_owned()), ("b", "x".to_owned())];
        assert_eq!(fill_known("{a} {b}", &values), "{b} x");
    }

    #[test]
    fn braces_that_are_not_a_known_name_are_left_as_they_are() {
        let values = [("file", "f".to_owned())];
        assert_eq!(
            fill_known("git log @{upstream} -- {file} ${HOME} {} { x } {", &values),
            "git log @{upstream} -- f ${HOME} {} { x } {"
        );
    }

    #[test]
    fn a_name_after_a_brace_that_is_not_one_is_filled_in() {
        let values = [("id", "1".to_owned())];
        assert_eq!(fill_known("{ {id}", &values), "{ 1");
    }
}
